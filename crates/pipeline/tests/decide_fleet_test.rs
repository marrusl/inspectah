//! `decide_fleet` over the merge's facts: the tallies the merge records,
//! and the fleet pass's rules in their order (spec § 4.4, § 4.6).

use crate::own_base::merge_snapshots;
use inspectah_core::aggregate::{Contribution, HostContribution, ItemKey, RowKind};
use inspectah_core::defaults::reasons::{DefaultReason, NeedsReviewCause};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::aggregate::{AggregatePrevalence, ReasonHosts};
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::nonrpm::{
    NonRpmItem, NonRpmSoftwareSection, UnmanagedFile, UnmanagedFileSection,
};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
use inspectah_core::types::scheduled::{CronJob, ScheduledTaskSection};
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, SelinuxContext, SelinuxSection,
};
use inspectah_core::types::units::{
    CarriedUnit, DefaultTarget, PresetDefault, TargetUnit, UnitFragment, UnitName, UnitSection,
    UnitState, UnitStateChange, UnitSubject,
};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};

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
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the host writes");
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

/// Three hosts with a CA certificate each at one path stay three variants
/// after redaction: a certificate is public, and a placeholder in its place
/// made the three files read as one.
#[test]
fn hosts_with_different_certificates_at_one_path_stay_distinct() {
    const CA: &str = "/etc/ipa/ca.crt";
    let certificate = |host: &str| {
        format!(
            "-----BEGIN CERTIFICATE-----\nMIIDfake{}{}\n-----END CERTIFICATE-----\n",
            host.replace('-', ""),
            "A".repeat(48)
        )
    };
    let names = ["host-a", "host-b", "host-c"];
    let hosts = names
        .iter()
        .map(|name| {
            let mut snapshot = host(name);
            snapshot.config = Some(ConfigSection {
                files: vec![ConfigFileEntry {
                    path: CA.into(),
                    content: certificate(name),
                    ..Default::default()
                }],
                withheld: Vec::new(),
            });
            redact(&mut snapshot, &RedactOptions::default());
            assert_eq!(snapshot.redactions, [], "{name}");
            snapshot
        })
        .collect();
    let merged = fleet(hosts);
    let mut got: Vec<String> = merged
        .config
        .expect("a config section")
        .files
        .into_iter()
        .filter(|f| f.path == CA)
        .map(|f| f.content)
        .collect();
    got.sort();
    assert_eq!(got, names.map(certificate));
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
        cause: NeedsReviewCause::NoRepoSource,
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

/// A locked row and a machine-state row are decided before host agreement,
/// so host agreement reads neither. An untouched machine-state exclusion
/// keeps its reason, which the fleet row counts with its hosts (spec § 9.2).
#[test]
fn locked_and_machine_state_rows_are_final() {
    use inspectah_core::defaults::reasons::LockReason;
    assert_eq!(
        Contribution::of(&Disposition::Locked {
            reason: LockReason::IncompatibleService
        }),
        Contribution::Final {
            included: false,
            edited: false,
            reason: None,
        }
    );
    let member = inspectah_core::types::machine_state::CarriableMember::Hostname;
    assert_eq!(
        Contribution::of(&Disposition::Decided {
            include: true,
            reason: Some(DefaultReason::MachineState { member }),
            edited: true,
        }),
        Contribution::Final {
            included: true,
            edited: true,
            reason: None,
        }
    );
    let untouched = DefaultReason::MachineState { member };
    assert_eq!(
        Contribution::of(&Disposition::decided(false, Some(untouched.clone()))),
        Contribution::Final {
            included: false,
            edited: false,
            reason: Some(untouched),
        }
    );
    assert_eq!(
        inspectah_core::defaults::rules::host_agreement(&[HostContribution {
            host: "a".into(),
            contribution: Contribution::of(&Disposition::decided(
                false,
                Some(DefaultReason::MachineState { member }),
            )),
        }]),
        Disposition::included(),
        "host agreement never reads a final row's reason"
    );
}

/// The merge records each host's active tuned profile in host order; a
/// host with no kernel and boot section has none. A host's kernel
/// arguments reach the fleet through its rows, not its command line.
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
        facts.host_tuned_profiles(),
        [
            ("host-a".to_string(), String::new()),
            ("host-b".to_string(), "balanced".to_string()),
        ]
    );
}

// ---------------------------------------------------------------------------
// Presence and the payload kinds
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
    assert_eq!(
        tuned_fleet(&["virtual-guest", "virtual-guest", "virtual-guest"]),
        Disposition::decided(false, Some(DefaultReason::StockTunedProfile)),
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

/// Hosts that set different profiles: the most prevalent wins and is
/// included (spec § 6.8).
#[test]
fn tuned_most_prevalent_custom_included() {
    assert_eq!(
        tuned_fleet(&[
            "my-custom-profile",
            "my-custom-profile",
            "throughput-performance"
        ]),
        Disposition::included(),
    );
}

/// A host with no active profile does not have the item.
#[test]
fn tuned_not_on_every_host_excluded() {
    assert_eq!(
        tuned_fleet(&["my-custom-profile", "my-custom-profile", ""]),
        Disposition::decided(false, Some(DefaultReason::NotOnEveryHost)),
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

/// Three hosts with leaf data: a universal leaf is included, a leaf on two
/// of three is excluded as not on every host, and a package that is a
/// leaf nowhere keeps its row, excluded with `installed_with` (spec
/// § 6.3).
#[test]
fn every_package_keeps_its_row() {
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
    let vim = find("vim").expect("vim keeps its row");
    assert!(vim.disposition.is_included(), "universal leaf vim");
    assert_eq!(vim.aggregate.as_ref().unwrap().count, 3);
    let htop = find("htop").expect("partial leaf htop keeps its row");
    assert_eq!(
        htop.disposition,
        excluded_with(DefaultReason::NotOnEveryHost),
        "partial leaf htop"
    );
    assert_eq!(htop.aggregate.as_ref().unwrap().count, 2);
    let glibc = find("glibc").expect("glibc, a leaf nowhere, keeps its row");
    assert_eq!(
        glibc.disposition,
        excluded_with(DefaultReason::InstalledWith { parents: vec![] })
    );
    assert_eq!(glibc.aggregate.as_ref().unwrap().explicit_on, Some(0));
}

/// A package absent from one host is excluded as not on every host; it is
/// still a fleet leaf, explicit on every host with leaf data that has it.
/// The leaf on every host is included.
#[test]
fn leaf_on_the_hosts_that_have_it() {
    let merged = fleet_of(
        &["host-a", "host-b"],
        vec![
            leaf_section(&["git", "vim"], Some(&["git", "vim"])),
            leaf_section(&["vim"], Some(&["vim"])),
        ],
        put_rpm,
    );
    let rpm = merged.rpm.unwrap();
    assert_eq!(
        rpm.leaf_packages,
        Some(vec!["git.x86_64".into(), "vim.x86_64".into()])
    );
    assert_eq!(rpm.auto_packages, Some(vec![]));
    let find = |name: &str| rpm.packages_added.iter().find(|p| p.name == name).unwrap();
    assert!(find("vim").disposition.is_included(), "leaf on every host");
    assert_eq!(
        find("git").disposition,
        excluded_with(DefaultReason::NotOnEveryHost),
        "partial leaf"
    );
}

/// A host with no leaf data reads nothing for the leaf rule, but a package
/// it does not have is still not on every host (spec § 4.4, § 6.1).
#[test]
fn a_package_missing_from_a_host_without_leaf_data_is_not_on_every_host() {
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
    assert_eq!(
        rpm.packages_added[0].disposition,
        Disposition::decided(false, Some(DefaultReason::NotOnEveryHost)),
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

/// Each variant is on one of two hosts. The path is on every host, so the
/// selected variant carries its include and the other is excluded.
#[test]
fn a_path_on_every_host_includes_its_selected_variant() {
    let merged = fleet_of(
        &["h1", "h2"],
        vec![conf(Some("aaa")), conf(Some("bbb"))],
        put_config,
    );
    let files = merged.config.unwrap().files;
    assert_eq!(files.len(), 2);
    let included: Vec<_> = files.iter().map(|f| f.disposition.is_included()).collect();
    assert_eq!(included, vec![true, false], "{files:#?}");
}

/// A host that could not read a file is present and makes no decision, so
/// it does not veto the variant the others hold (spec § 4.4, decision 27),
/// in either host order. Its row stays informational.
#[test]
fn an_uncaptured_copy_does_not_veto() {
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
        assert_eq!(files[0].disposition, Disposition::included(), "{files:?}");
        assert!(files[1].disposition.is_informational(), "{files:?}");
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
                method: "python venv".to_string(),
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

/// A host whose row ships no bytes beside one that does: the path is
/// excluded with `entry_kinds_differ`, so neither entry is included, in
/// either host order.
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

/// A runtime updater each host excluded, untouched, with the reason the
/// scan gives, comes out excluded with that reason and not locked: each
/// host contributes it (spec § 4.4). Control: an ordinary unit each host
/// excluded with no reason contributes an include and merges included.
#[test]
fn a_runtime_updater_excluded_on_every_host_merges_excluded() {
    let make_sc = |unit: &str| {
        let mut change = UnitStateChange::new(
            carried_unit(unit),
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )
        .unwrap();
        change.disposition = if unit == "dnf-automatic.timer" {
            Disposition::decided(false, Some(DefaultReason::RuntimeUpdater))
        } else {
            Disposition::excluded()
        };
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

/// The default target takes the most prevalent value when every host sets
/// one (spec § 6.8), and is excluded `not_on_every_host` when a host sets
/// none.
#[test]
fn the_default_target_takes_the_most_prevalent_value() {
    let decided = |names: &[Option<&str>]| {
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
        .map(|t| {
            (
                t.target.name().as_unit_name().as_str().to_owned(),
                t.disposition,
            )
        })
    };
    let included = |name: &str| Some((name.to_owned(), Disposition::included()));
    assert_eq!(
        decided(&[
            Some("multi-user.target"),
            Some("graphical.target"),
            Some("graphical.target"),
        ]),
        included("graphical.target")
    );
    assert_eq!(
        decided(&[Some("graphical.target"), Some("graphical.target")]),
        included("graphical.target")
    );
    assert!(
        decided(&[Some("multi-user.target"), Some("graphical.target")])
            .is_some_and(|(_, d)| d == Disposition::included()),
        "a tie still includes the winner"
    );
    assert_eq!(
        decided(&[Some("graphical.target"), None]),
        Some((
            "graphical.target".to_owned(),
            Disposition::decided(false, Some(DefaultReason::NotOnEveryHost))
        ))
    );
    assert_eq!(decided(&[None, None]), None);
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

fn fcontext_disposition(rule: &FcontextRule) -> &Disposition {
    match rule {
        FcontextRule::Label { disposition, .. }
        | FcontextRule::Unlabel { disposition, .. }
        | FcontextRule::Equivalence { disposition, .. } => disposition,
        other => panic!("expected a rule with a disposition, got {other:?}"),
    }
}

fn fcontext_reason(rule: &FcontextRule) -> Option<DefaultReason> {
    match fcontext_disposition(rule) {
        Disposition::Decided { reason, .. } => reason.clone(),
        other => panic!("expected a decided rule, got {other:?}"),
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
    let reasons: Vec<_> = rules.iter().map(fcontext_reason).collect();
    assert_eq!(
        reasons,
        vec![
            Some(DefaultReason::NotOnEveryHost),
            Some(DefaultReason::ValueDiffersAcrossHosts),
            Some(DefaultReason::NotOnEveryHost),
        ],
        "/opt/a, /opt/shared, /opt/c: {rules:#?}"
    );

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
    assert_eq!(
        fcontext_reason(&rules[0]),
        Some(DefaultReason::ValueDiffersAcrossHosts)
    );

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
    // A fleet has one default-target item, whichever target a host sets.
    let target_key = ItemKey {
        kind: RowKind::DefaultTarget,
        key: String::new(),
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
    // The rule merger compares the value a rule sets, never its
    // disposition, so the three hosts hold one value.
    assert_eq!((prevalence.count, prevalence.aggregate_count), (3, None));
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

// ---------------------------------------------------------------------------
// § 4.4 and § 4.6: host agreement, the reason table, the precedence matrix
// ---------------------------------------------------------------------------

/// A host's row at [`APP_CONF`] for the agreement and reason cases.
#[derive(Clone)]
enum Row {
    /// A captured copy with this content and disposition.
    Copy(&'static str, Disposition),
    /// A copy the scan could not read.
    Unread,
    /// A cross-tree symlink placeholder.
    Placeholder,
}

fn app_conf_row(row: &Row) -> ConfigFileEntry {
    match row {
        Row::Copy(content, disposition) => ConfigFileEntry {
            path: APP_CONF.into(),
            content: (*content).into(),
            disposition: disposition.clone(),
            ..Default::default()
        },
        Row::Unread => ConfigFileEntry {
            path: APP_CONF.into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "the file could not be read",
                )),
            },
            ..Default::default()
        },
        Row::Placeholder => ConfigFileEntry {
            path: APP_CONF.into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::CrossTreeSymlink,
                    "a link into another tree",
                )),
            },
            ..Default::default()
        },
    }
}

/// The fleet of one config row per host, each host written and read back
/// as its tarball carries it, decided, written and read back.
fn config_fleet(rows: &[(&str, Row)]) -> InspectionSnapshot {
    let hosts = rows
        .iter()
        .map(|(name, row)| {
            let mut snapshot = host(name);
            snapshot.config = Some(ConfigSection {
                files: vec![app_conf_row(row)],
                withheld: Vec::new(),
            });
            written_and_read(&snapshot)
        })
        .collect();
    written_and_read(&fleet(hosts))
}

/// The disposition the path carries: its selected (or only) row's.
fn selected_disposition(fleet: &InspectionSnapshot) -> Disposition {
    use inspectah_core::types::aggregate::VariantSelection;
    let files = &fleet.config.as_ref().expect("a config section").files;
    files
        .iter()
        .find(|f| {
            matches!(
                f.variant_selection,
                VariantSelection::Selected | VariantSelection::Only
            ) && !f.disposition.is_informational()
        })
        .unwrap_or_else(|| panic!("no selected row: {files:#?}"))
        .disposition
        .clone()
}

fn conf_item() -> ItemKey {
    ItemKey {
        kind: RowKind::ConfigFile,
        key: APP_CONF.into(),
    }
}

fn leftover(package: &str) -> DefaultReason {
    DefaultReason::RemovedPackageLeftover {
        package: package.into(),
    }
}

fn excluded_with(reason: DefaultReason) -> Disposition {
    Disposition::decided(false, Some(reason))
}

/// One host-agreement case: its name, each host's row, and the path's
/// expected disposition.
type AgreementCase = (&'static str, Vec<(&'static str, Row)>, Disposition);

/// § 4.4: a fleet row is included only when every host has it and every
/// host with a decision included it. An unread host and a placeholder host
/// make no decision and do not veto; an untouched host carries a
/// host-fact reason and an edited host its include; the fleet row carries
/// the excluding hosts' one reason, or `not_included_on_every_host`.
#[test]
fn host_agreement() {
    let inc = || Row::Copy("workers=4\n", Disposition::included());
    let cases: Vec<AgreementCase> = vec![
        (
            "every host included it",
            vec![("a", inc()), ("b", inc())],
            Disposition::included(),
        ),
        (
            "an unread host does not veto",
            vec![("a", inc()), ("b", Row::Unread)],
            Disposition::included(),
        ),
        (
            "a placeholder host does not veto an empty file",
            vec![
                ("a", Row::Copy("", Disposition::included())),
                ("b", Row::Placeholder),
            ],
            Disposition::included(),
        ),
        (
            "a placeholder host does not veto, in the other order",
            vec![
                ("a", Row::Placeholder),
                ("b", Row::Copy("", Disposition::included())),
            ],
            Disposition::included(),
        ),
        (
            "an untouched host-fact exclusion carries its reason",
            vec![
                ("a", inc()),
                (
                    "b",
                    Row::Copy("workers=4\n", excluded_with(leftover("oldapp"))),
                ),
            ],
            excluded_with(leftover("oldapp")),
        ),
        (
            "an untouched context reason is not carried",
            vec![
                ("a", inc()),
                (
                    "b",
                    Row::Copy("workers=4\n", excluded_with(DefaultReason::NotNeeded)),
                ),
            ],
            Disposition::included(),
        ),
        (
            "an edited exclusion gives no reason",
            vec![
                ("a", inc()),
                (
                    "b",
                    Row::Copy("workers=4\n", Disposition::included().with_edit(false)),
                ),
            ],
            excluded_with(DefaultReason::NotIncludedOnEveryHost),
        ),
        (
            "an edited include does not outvote a host that excluded it",
            vec![
                (
                    "a",
                    Row::Copy(
                        "workers=4\n",
                        excluded_with(leftover("oldapp")).with_edit(true),
                    ),
                ),
                (
                    "b",
                    Row::Copy("workers=4\n", excluded_with(leftover("oldapp"))),
                ),
            ],
            excluded_with(leftover("oldapp")),
        ),
        (
            "an edited include beside an untouched include",
            vec![
                (
                    "a",
                    Row::Copy(
                        "workers=4\n",
                        excluded_with(leftover("oldapp")).with_edit(true),
                    ),
                ),
                ("b", inc()),
            ],
            Disposition::included(),
        ),
        (
            "two hosts, two host-fact reasons",
            vec![
                (
                    "a",
                    Row::Copy("workers=4\n", excluded_with(leftover("oldapp"))),
                ),
                (
                    "b",
                    Row::Copy("workers=4\n", excluded_with(leftover("otherapp"))),
                ),
            ],
            excluded_with(DefaultReason::NotIncludedOnEveryHost),
        ),
        (
            "one reason and one edited exclusion",
            vec![
                (
                    "a",
                    Row::Copy("workers=4\n", excluded_with(leftover("oldapp"))),
                ),
                (
                    "b",
                    Row::Copy("workers=4\n", Disposition::included().with_edit(false)),
                ),
            ],
            excluded_with(DefaultReason::NotIncludedOnEveryHost),
        ),
    ];
    for (name, rows, expected) in cases {
        let fleet = config_fleet(&rows);
        assert_eq!(selected_disposition(&fleet), expected, "{name}");
    }

    // The unread host is counted on the row, with its advisory.
    let fleet = config_fleet(&[("a", inc()), ("b", Row::Unread), ("c", inc())]);
    let files = &fleet.config.as_ref().unwrap().files;
    let prevalence = files[0].aggregate.as_ref().unwrap();
    assert_eq!(
        (
            prevalence.count,
            prevalence.aggregate_count,
            prevalence.total
        ),
        (2, Some(3), 3)
    );
    assert_eq!((prevalence.included_on, prevalence.no_decision), (2, 1));
    assert_eq!(
        inspectah_core::aggregate::advisories::item_advisories(&fleet, &conf_item()),
        vec![CarryAdvisory::ContentNotRead { hosts: 1 }]
    );

    // No host's copy could be read: the row stays informational.
    let fleet = config_fleet(&[("a", Row::Unread), ("b", Row::Unread)]);
    let files = &fleet.config.as_ref().unwrap().files;
    assert_eq!(files.len(), 1);
    assert!(files[0].disposition.is_informational(), "{files:#?}");
    assert_eq!(
        inspectah_core::aggregate::advisories::item_advisories(&fleet, &conf_item()),
        vec![CarryAdvisory::ContentNotRead { hosts: 2 }]
    );
}

/// The first acceptance case (spec § 6.2): two hosts, each with its own
/// `/etc/sysctl.d/99-driftify.conf`, both included. The path is on 2/2
/// hosts with two variants at 1/1; the fleet is smaller than 3, so the
/// per-host rule does not apply. The winner is the lower content hash, it
/// is included with the `tied_winner` advisory, and the other variant is
/// excluded.
#[test]
fn first_acceptance_case() {
    use inspectah_core::types::aggregate::VariantSelection;
    use inspectah_core::types::hash::ContentHash;
    const PATH: &str = "/etc/sysctl.d/99-driftify.conf";
    let a = "vm.swappiness = 10\nnet.core.somaxconn = 4096\n";
    let b = "vm.swappiness = 30\nnet.core.somaxconn = 4096\n";
    for names in [["rhel10-a", "rhel10-b"], ["rhel10-b", "rhel10-a"]] {
        let hosts = names
            .iter()
            .zip([a, b])
            .map(|(name, content)| {
                let mut snapshot = host(name);
                snapshot.config = Some(ConfigSection {
                    files: vec![ConfigFileEntry {
                        path: PATH.into(),
                        content: content.into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    }],
                    withheld: Vec::new(),
                });
                written_and_read(&snapshot)
            })
            .collect();
        let fleet = written_and_read(&fleet(hosts));
        let files = &fleet.config.as_ref().unwrap().files;
        assert_eq!(files.len(), 2);
        let winner_content = [a, b]
            .into_iter()
            .min_by_key(|c| ContentHash::from_content(c.as_bytes()))
            .unwrap();
        let selected = &files[0];
        assert_eq!(selected.variant_selection, VariantSelection::Selected);
        assert_eq!(selected.content, winner_content, "winner by hash");
        assert_eq!(selected.disposition, Disposition::included());
        assert_eq!(files[1].disposition, Disposition::excluded());
        let prevalence = selected.aggregate.as_ref().unwrap();
        assert_eq!(
            (
                prevalence.count,
                prevalence.aggregate_count,
                prevalence.total
            ),
            (1, Some(2), 2)
        );
        let advisories = inspectah_core::aggregate::advisories::item_advisories(
            &fleet,
            &ItemKey {
                kind: RowKind::ConfigFile,
                key: PATH.into(),
            },
        );
        assert_eq!(
            advisories,
            vec![CarryAdvisory::TiedWinner {
                winner_hosts_list: selected.aggregate.as_ref().unwrap().hosts.clone(),
                winner_hosts: 1,
                total: 2,
                tied_count: 1,
            }]
        );
    }
}

/// § 6.2's per-host rule needs at least three hosts: three hosts with
/// three contents exclude the path `per_host_content`, and two hosts with
/// two contents do not.
#[test]
fn per_host_rule_at_three_not_two() {
    let copy = |content: &'static str| Row::Copy(content, Disposition::included());
    let three = config_fleet(&[
        ("a", copy("id=1\n")),
        ("b", copy("id=2\n")),
        ("c", copy("id=3\n")),
    ]);
    assert_eq!(
        selected_disposition(&three),
        excluded_with(DefaultReason::PerHostContent)
    );
    let files = &three.config.as_ref().unwrap().files;
    assert!(
        files.iter().all(|f| !f.disposition.is_included()),
        "{files:#?}"
    );

    let two = config_fleet(&[("a", copy("id=1\n")), ("b", copy("id=2\n"))]);
    assert_eq!(selected_disposition(&two), Disposition::included());

    // A package's payload differing on every host is not per-host
    // content: the rule is for kinds whose payload the fleet compares.
    let version = |v: &str| {
        vec![PackageEntry {
            version: v.into(),
            ..package("httpd", Disposition::included())
        }]
    };
    let fleet = packages_fleet(&[
        ("a", version("1")),
        ("b", version("2")),
        ("c", version("3")),
    ]);
    assert_eq!(
        package_disposition(&fleet, "httpd"),
        Disposition::included()
    );
}

const UNMANAGED_PATH: &str = "/opt/app/bin";

fn unmanaged_keyed(digest: &str) -> UnmanagedFile {
    UnmanagedFile {
        path: UNMANAGED_PATH.into(),
        size: 10,
        content_hash: digest.into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

fn unmanaged_withheld() -> UnmanagedFile {
    use inspectah_core::types::nonrpm::{FileType, PayloadRedaction, UncheckedPayload};
    UnmanagedFile {
        path: UNMANAGED_PATH.into(),
        size: 10,
        file_type: FileType::DataFile,
        payload_redaction: PayloadRedaction::Withheld(UncheckedPayload::NotUtf8),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

fn unmanaged_link() -> UnmanagedFile {
    use inspectah_core::types::nonrpm::FileType;
    UnmanagedFile {
        path: UNMANAGED_PATH.into(),
        file_type: FileType::Symlink,
        link_target: "releases/v2".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// § 6.2, decision 48: a keyed entry beside a withheld payload, and a
/// keyed entry beside a link, each in both hostname orders. The path is
/// excluded `entry_kinds_differ` at `plain`, each entry keeps its own
/// hosts, the other host is present, and both hosts' includes are counted.
#[test]
fn entry_kinds_differ_cases() {
    use inspectah_core::types::machine_state::OverrideLevel;
    let digest = "a".repeat(64);
    for (case, other) in [
        ("withheld", unmanaged_withheld()),
        ("link", unmanaged_link()),
    ] {
        for (first, second) in [("h1", "h2"), ("h2", "h1")] {
            let named = [(first, unmanaged_keyed(&digest)), (second, other.clone())];
            let hosts = named
                .iter()
                .map(|(name, row)| {
                    let mut snapshot = host(name);
                    snapshot.unmanaged_files = Some(UnmanagedFileSection {
                        items: vec![row.clone()],
                        total_count: 1,
                        ..Default::default()
                    });
                    written_and_read(&snapshot)
                })
                .collect();
            let fleet = written_and_read(&fleet(hosts));
            let items = &fleet.unmanaged_files.as_ref().unwrap().items;
            assert_eq!(items.len(), 2, "{case} {first}: {items:#?}");
            let keyed = items.iter().find(|f| !f.content_hash.is_empty()).unwrap();
            let unkeyed = items.iter().find(|f| f.content_hash.is_empty()).unwrap();
            let reason = excluded_with(DefaultReason::EntryKindsDiffer);
            assert_eq!(keyed.disposition, reason, "{case} {first}");
            assert_eq!(keyed.disposition.level(true), OverrideLevel::Plain);
            assert!(!unkeyed.disposition.is_included(), "{case} {first}");
            let keyed_p = keyed.aggregate.as_ref().unwrap();
            let unkeyed_p = unkeyed.aggregate.as_ref().unwrap();
            assert_eq!(keyed_p.hosts, vec![first.to_string()], "{case}");
            assert_eq!(unkeyed_p.hosts, vec![second.to_string()], "{case}");
            assert_eq!(keyed_p.aggregate_count, Some(2), "{case}");
            assert_eq!(keyed_p.included_on, 2, "{case}: both includes counted");
        }
    }
}

fn pkg_row(name: &str, disposition: Disposition, repoless: bool) -> PackageEntry {
    PackageEntry {
        repoless_annotation: if repoless {
            "no enabled repo provides it".into()
        } else {
            String::new()
        },
        ..package(name, disposition)
    }
}

/// The fleet of one row list per host, each host written and read back.
fn rows_fleet<S: Clone>(
    named: &[(&str, S)],
    put: impl Fn(&mut InspectionSnapshot, S),
) -> InspectionSnapshot {
    let hosts = named
        .iter()
        .map(|(name, section)| {
            let mut snapshot = host(name);
            put(&mut snapshot, section.clone());
            written_and_read(&snapshot)
        })
        .collect();
    written_and_read(&fleet(hosts))
}

fn packages_fleet(named: &[(&str, Vec<PackageEntry>)]) -> InspectionSnapshot {
    rows_fleet(named, |s, pkgs| {
        s.rpm = Some(RpmSection {
            packages_added: pkgs,
            ..Default::default()
        })
    })
}

fn package_disposition(fleet: &InspectionSnapshot, name: &str) -> Disposition {
    fleet
        .rpm
        .as_ref()
        .unwrap()
        .packages_added
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no row for {name}"))
        .disposition
        .clone()
}

fn state_change(unit: &str, state: UnitState, disposition: Disposition) -> UnitStateChange {
    let mut change =
        UnitStateChange::new(carried_unit(unit), state, Some(PresetDefault::Disable)).unwrap();
    change.disposition = disposition;
    change
}

/// § 4.6's reason table: one case per row this task's rules set, each
/// through serialized host snapshots. The rows the later fleet tasks set
/// (`installed_with`, `not_needed`, `unit_owner_held`, `unit_not_in_image`,
/// the machine-state reasons and `machine_identity`) are theirs.
#[test]
fn reason_table() {
    use inspectah_core::defaults::reasons::LockReason;
    let inc = Disposition::included;
    let two = ["a", "b"];

    // Step 6, a host-fact reason from every host's contribution.
    let fleet = config_fleet(&[
        ("a", Row::Copy("x=1\n", excluded_with(leftover("oldapp")))),
        ("b", Row::Copy("x=1\n", excluded_with(leftover("oldapp")))),
    ]);
    assert_eq!(
        selected_disposition(&fleet),
        excluded_with(leftover("oldapp")),
        "removed_package_leftover"
    );

    let env = |disposition: Disposition| NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            name: "myapp-venv".into(),
            path: "/opt/myapp/venv".into(),
            method: "python venv".into(),
            confidence: "medium".into(),
            disposition,
            ..Default::default()
        }],
        env_files: vec![],
    };
    let low = excluded_with(DefaultReason::LowConfidence);
    let fleet = rows_fleet(
        &[("a", env(low.clone())), ("b", env(low.clone()))],
        |s, n| s.non_rpm_software = Some(n),
    );
    assert_eq!(
        fleet.non_rpm_software.unwrap().items[0].disposition,
        low,
        "low_confidence"
    );

    for reason in [
        DefaultReason::InstallerDefault,
        DefaultReason::NeedsReview {
            cause: NeedsReviewCause::LocalInstall,
        },
    ] {
        let rows: Vec<(&str, Vec<PackageEntry>)> = two
            .iter()
            .map(|h| {
                (
                    *h,
                    vec![pkg_row("tool", excluded_with(reason.clone()), false)],
                )
            })
            .collect();
        assert_eq!(
            package_disposition(&packages_fleet(&rows), "tool"),
            excluded_with(reason.clone()),
            "{reason:?}"
        );
    }

    let updater = || UnitSection {
        state_changes: vec![state_change(
            "dnf-automatic.timer",
            UnitState::Enabled,
            excluded_with(DefaultReason::RuntimeUpdater),
        )],
        ..Default::default()
    };
    let fleet = rows_fleet(&[("a", updater()), ("b", updater())], |s, u| {
        s.units = Some(u)
    });
    assert_eq!(
        fleet.units.unwrap().state_changes[0].disposition,
        excluded_with(DefaultReason::RuntimeUpdater),
        "runtime_updater"
    );

    // Step 7: a repo-less package on every host, untouched.
    let rows: Vec<(&str, Vec<PackageEntry>)> = two
        .iter()
        .map(|h| {
            (
                *h,
                vec![pkg_row(
                    "localtool",
                    excluded_with(DefaultReason::UnknownProvenance),
                    true,
                )],
            )
        })
        .collect();
    assert_eq!(
        package_disposition(&packages_fleet(&rows), "localtool"),
        excluded_with(DefaultReason::UnknownProvenance),
        "unknown_provenance"
    );

    // Step 5.
    let merged = fleet_of(
        &["host-a", "host-b", "host-c"],
        quadlet_hosts(2, 3),
        put_containers,
    );
    assert_eq!(
        merged.containers.unwrap().quadlet_units[0].disposition,
        excluded_with(DefaultReason::NotOnEveryHost),
        "not_on_every_host"
    );

    let rules = |type_: &str| SelinuxSection {
        fcontext_rules: vec![label("/srv/www(/.*)?", type_)],
        ..Default::default()
    };
    let fleet = rows_fleet(
        &[
            ("a", rules("httpd_sys_content_t")),
            ("b", rules("public_content_t")),
        ],
        |s, r| s.selinux = Some(r),
    );
    assert_eq!(
        fcontext_reason(&fleet.selinux.unwrap().fcontext_rules[0]),
        Some(DefaultReason::ValueDiffersAcrossHosts),
        "value_differs_across_hosts"
    );

    let fleet = rows_fleet(
        &[
            ("a", unmanaged_keyed(&"b".repeat(64))),
            ("b", unmanaged_link()),
        ],
        |s, row| {
            s.unmanaged_files = Some(UnmanagedFileSection {
                items: vec![row],
                total_count: 1,
                ..Default::default()
            })
        },
    );
    let items = fleet.unmanaged_files.unwrap().items;
    assert_eq!(
        items[0].disposition,
        excluded_with(DefaultReason::EntryKindsDiffer),
        "entry_kinds_differ"
    );

    let copy = |c: &'static str| Row::Copy(c, inc());
    let fleet = config_fleet(&[("a", copy("1\n")), ("b", copy("2\n")), ("c", copy("3\n"))]);
    assert_eq!(
        selected_disposition(&fleet),
        excluded_with(DefaultReason::PerHostContent),
        "per_host_content"
    );

    // Step 6, hosts that excluded it for no one reason.
    let fleet = config_fleet(&[
        ("a", copy("1\n")),
        ("b", Row::Copy("1\n", inc().with_edit(false))),
    ]);
    assert_eq!(
        selected_disposition(&fleet),
        excluded_with(DefaultReason::NotIncludedOnEveryHost),
        "not_included_on_every_host"
    );

    // Step 7, the fleet-only default.
    assert_eq!(
        tuned_fleet(&["balanced", "balanced"]),
        excluded_with(DefaultReason::StockTunedProfile),
        "stock_tuned_profile"
    );

    // Step 3, the locks, judged on the fleet's rows.
    let incompatible = || UnitSection {
        state_changes: vec![state_change(
            "dnf-makecache.timer",
            UnitState::Enabled,
            inc(),
        )],
        ..Default::default()
    };
    let fleet = rows_fleet(&[("a", incompatible()), ("b", incompatible())], |s, u| {
        s.units = Some(u)
    });
    assert_eq!(
        fleet.units.unwrap().state_changes[0].disposition,
        Disposition::Locked {
            reason: LockReason::IncompatibleService
        },
        "incompatible_service"
    );

    let own_repo = || RpmSection {
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:mrussell:inspectah.repo".into(),
            content: "[copr:inspectah]\nbaseurl=https://example.invalid/\n".into(),
            disposition: inc(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let fleet = rows_fleet(&[("a", own_repo()), ("b", own_repo())], |s, r| {
        s.rpm = Some(r)
    });
    assert_eq!(
        fleet.rpm.unwrap().repo_files[0].disposition,
        Disposition::Locked {
            reason: LockReason::InspectahOwnRepo
        },
        "inspectah_own_repo"
    );

    let platform = || {
        vec![PackageEntry {
            source_repo: "anaconda".into(),
            ..pkg_row("grub2-tools", inc(), false)
        }]
    };
    let fleet = packages_fleet(&[("a", platform()), ("b", platform())]);
    assert_eq!(
        package_disposition(&fleet, "grub2-tools"),
        Disposition::Locked {
            reason: LockReason::InstallerPlatform
        },
        "installer_platform"
    );
}

/// § 12.1's precedence test, the rows this task's rules decide. Task 20
/// adds rows 1 and 6, and Task 24 rows 3 to 5.
#[test]
fn fleet_rule_precedence_matrix() {
    use inspectah_core::types::machine_state::OverrideLevel;
    let inc = Disposition::included;

    // Row 2: three contents at one path, each host included its own.
    let copy = |c: &'static str| Row::Copy(c, inc());
    let fleet = config_fleet(&[("a", copy("1\n")), ("b", copy("2\n")), ("c", copy("3\n"))]);
    assert_eq!(
        selected_disposition(&fleet),
        excluded_with(DefaultReason::PerHostContent),
        "row 2"
    );
    let advisories = inspectah_core::aggregate::advisories::item_advisories(&fleet, &conf_item());
    assert!(
        matches!(
            advisories.as_slice(),
            [
                CarryAdvisory::TiedWinner {
                    tied_count: 2,
                    winner_hosts: 1,
                    total: 3,
                    ..
                },
                CarryAdvisory::MinorityWinner {
                    winner_hosts: 1,
                    total: 3
                },
            ]
        ),
        "row 2: {advisories:?}"
    );

    // Row 7: every host includes the stock profile, untouched.
    assert_eq!(
        tuned_fleet(&["virtual-guest", "virtual-guest", "virtual-guest"]),
        excluded_with(DefaultReason::StockTunedProfile),
        "row 7"
    );

    // Row 8: two hosts with context X, one with Y, one without the rule.
    let rules = |type_: Option<&str>| SelinuxSection {
        fcontext_rules: type_
            .map(|t| label("/srv/www(/.*)?", t))
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let fleet = rows_fleet(
        &[
            ("a", rules(Some("httpd_sys_content_t"))),
            ("b", rules(Some("httpd_sys_content_t"))),
            ("c", rules(Some("public_content_t"))),
            ("d", rules(None)),
        ],
        |s, r| s.selinux = Some(r),
    );
    let rule = &fleet.selinux.as_ref().unwrap().fcontext_rules[0];
    let disposition = fcontext_disposition(rule);
    assert_eq!(
        *disposition,
        excluded_with(DefaultReason::ValueDiffersAcrossHosts),
        "row 8"
    );
    assert_eq!(disposition.level(true), OverrideLevel::Warn, "row 8");
    let FcontextRule::Label {
        aggregate, values, ..
    } = rule
    else {
        panic!("row 8: expected a Label, got {rule:?}");
    };
    let prevalence = aggregate.as_ref().unwrap();
    assert_eq!(
        (prevalence.aggregate_count, prevalence.total),
        (Some(3), 4),
        "row 8 shows 3/4"
    );
    let hosts: Vec<Vec<String>> = values
        .as_ref()
        .unwrap()
        .iter()
        .map(|v| v.hosts.clone())
        .collect();
    assert_eq!(
        hosts,
        vec![
            vec!["a".to_string(), "b".to_string()],
            vec!["c".to_string()]
        ],
        "row 8: each value with its hosts"
    );

    // Row 9: a repo-less package on two hosts of three, untouched; and a
    // repo-less package on every host that one host excluded by an edit.
    let untouched = excluded_with(DefaultReason::UnknownProvenance);
    let fleet = packages_fleet(&[
        (
            "a",
            vec![
                pkg_row("partial", untouched.clone(), true),
                pkg_row("edited", untouched.clone(), true),
            ],
        ),
        (
            "b",
            vec![
                pkg_row("partial", untouched.clone(), true),
                pkg_row("edited", untouched.clone(), true),
            ],
        ),
        (
            "c",
            vec![pkg_row("edited", untouched.with_edit(false), true)],
        ),
    ]);
    for name in ["partial", "edited"] {
        let disposition = package_disposition(&fleet, name);
        assert_eq!(disposition, untouched, "row 9: {name}");
        assert_eq!(
            disposition.level(true),
            OverrideLevel::Warn,
            "row 9: {name}"
        );
    }
    let rpm = fleet.rpm.as_ref().unwrap();
    let prevalence = |name: &str| {
        rpm.packages_added
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.aggregate.clone())
            .unwrap()
    };
    assert_eq!(
        (prevalence("partial").count, prevalence("partial").total),
        (2, 3),
        "row 9 shows 2/3"
    );
    assert_eq!(prevalence("edited").count, 3, "row 9");
    assert_eq!(
        prevalence("edited").edited_on,
        0,
        "row 9: an edited exclusion"
    );
}

// ---------------------------------------------------------------------------
// Locks are final through reconciliation; the lock check reads the fleet
// ---------------------------------------------------------------------------

const OWN_REPO: &str = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:mrussell:inspectah.repo";
const OWN_REPO_BODY: &str = "[copr:inspectah]\nbaseurl=https://example.invalid/\n";

/// § 4.6 step 9 changes no locked row: inspectah's own repo file, held as
/// a repo file and as its captured config twin on every host, keeps both
/// step-3 locks through the repo ownership reconciliation, and the fleet
/// passes the lock check.
#[test]
fn reconciliation_keeps_a_locked_own_repo_config_twin() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_pipeline::defaults::check_locks;
    let locked = || Disposition::Locked {
        reason: LockReason::InspectahOwnRepo,
    };
    let own = |s: &mut InspectionSnapshot, (): ()| {
        s.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: OWN_REPO.into(),
                content: OWN_REPO_BODY.into(),
                disposition: locked(),
                ..Default::default()
            }],
            ..Default::default()
        });
        s.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: OWN_REPO.into(),
                content: OWN_REPO_BODY.into(),
                disposition: locked(),
                ..Default::default()
            }],
            withheld: Vec::new(),
        });
    };
    let fleet = rows_fleet(&[("a", ()), ("b", ())], own);
    assert_eq!(
        fleet.rpm.as_ref().unwrap().repo_files[0].disposition,
        locked(),
        "the repo file"
    );
    let twin = &fleet.config.as_ref().unwrap().files[0];
    assert_eq!(twin.disposition, locked(), "the config twin: {twin:#?}");
    assert_eq!(check_locks(&fleet), Ok(()));
}

/// Re-aggregating a refined single-host export that holds inspectah's own
/// repo file as a locked repo file and a locked captured config twin, as
/// refine's normalizers leave it, with a host that has neither (an
/// aggregate needs two inputs): the repo ownership reconciliation on the
/// aggregate path does not shadow the config row's lock.
#[test]
fn reaggregated_refined_export_keeps_own_repo_config_lock() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_pipeline::defaults::check_locks;
    let locked = || Disposition::Locked {
        reason: LockReason::InspectahOwnRepo,
    };
    let mut export = host("refined");
    export.rpm = Some(RpmSection {
        repo_files: vec![RepoFile {
            path: OWN_REPO.into(),
            content: OWN_REPO_BODY.into(),
            disposition: locked(),
            ..Default::default()
        }],
        ..Default::default()
    });
    export.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            path: OWN_REPO.into(),
            content: OWN_REPO_BODY.into(),
            disposition: locked(),
            ..Default::default()
        }],
        withheld: Vec::new(),
    });
    let fleet = written_and_read(&fleet(vec![
        written_and_read(&export),
        written_and_read(&host("plain")),
    ]));
    let twin = &fleet.config.as_ref().unwrap().files[0];
    assert_eq!(twin.disposition, locked(), "the config twin: {twin:#?}");
    assert_eq!(
        fleet.rpm.as_ref().unwrap().repo_files[0].disposition,
        locked(),
        "the repo file"
    );
    assert_eq!(check_locks(&fleet), Ok(()));
}

/// § 4.5 and § 4.6 step 9: each exclusion the repo ownership
/// reconciliation makes carries `repo_ownership { cause }`, one case per
/// cause, through serialized host snapshots: a key no repo file names, a
/// default repo file, a rejected key and a key the base image ships. A
/// repo file and a key it names, neither excluded by a rule, stay
/// included.
#[test]
fn reason_table_repo_ownership() {
    use inspectah_core::defaults::reasons::RepoOwnershipCause;
    use inspectah_core::types::rpm::KeyRejection;
    const PUBLIC: &str =
        "-----BEGIN PGP PUBLIC KEY BLOCK-----\nmQENB\n-----END PGP PUBLIC KEY BLOCK-----\n";
    const SITE: &str = "/etc/yum.repos.d/site.repo";
    const DEFAULT: &str = "/etc/yum.repos.d/redhat.repo";
    const NAMED: &str = "/etc/pki/rpm-gpg/NAMED";
    const ORPHAN: &str = "/etc/pki/rpm-gpg/ORPHAN";
    const REJECTED: &str = "/etc/pki/rpm-gpg/REJECTED";
    const BASE: &str = "/etc/pki/rpm-gpg/BASE";
    let entry = |path: &str, content: &str| RepoFile {
        path: path.into(),
        content: content.into(),
        disposition: Disposition::excluded(),
        ..Default::default()
    };
    let rpm = || RpmSection {
        repo_files: vec![
            RepoFile {
                disposition: Disposition::included(),
                ..entry(
                    SITE,
                    "[site]\ngpgkey=file:///etc/pki/rpm-gpg/NAMED \
                     file:///etc/pki/rpm-gpg/REJECTED file:///etc/pki/rpm-gpg/BASE\n",
                )
            },
            RepoFile {
                is_default_repo: true,
                ..entry(DEFAULT, "[rhel]\n")
            },
        ],
        gpg_keys: vec![
            RepoFile {
                disposition: Disposition::included(),
                ..entry(NAMED, PUBLIC)
            },
            entry(ORPHAN, PUBLIC),
            RepoFile {
                rejected: Some(KeyRejection::NotPgp),
                ..entry(REJECTED, &KeyRejection::NotPgp.placeholder(REJECTED))
            },
            RepoFile {
                shipped_by_base: Some("redhat-release".into()),
                ..entry(BASE, PUBLIC)
            },
        ],
        ..Default::default()
    };
    let fleet = rows_fleet(&[("a", rpm()), ("b", rpm())], |s, r| s.rpm = Some(r));
    let rpm = fleet.rpm.as_ref().unwrap();
    let disposition = |path: &str| {
        rpm.repo_files
            .iter()
            .chain(&rpm.gpg_keys)
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("no row at {path}"))
            .disposition
            .clone()
    };
    let cause = |cause| excluded_with(DefaultReason::RepoOwnership { cause });
    for (path, expected) in [
        (SITE, Disposition::included()),
        (NAMED, Disposition::included()),
        (ORPHAN, cause(RepoOwnershipCause::Unnamed)),
        (DEFAULT, cause(RepoOwnershipCause::DefaultRepo)),
        (REJECTED, cause(RepoOwnershipCause::RejectedKey)),
        (BASE, cause(RepoOwnershipCause::BaseImageKey)),
    ] {
        assert_eq!(disposition(path), expected, "{path}");
    }
}

/// § 6.8: a kind with one payload and no picker reports a tie. Two hosts
/// whose cron job at one path differs hold one payload each: the winner
/// is tied 1/1 with the other payload, and the row shows that the
/// payload differs.
#[test]
fn a_two_host_differing_cron_job_is_a_tie() {
    use inspectah_core::aggregate::advisories::item_advisories;
    use inspectah_core::aggregate::merge::AggregateMergeable;
    let sched = |rpm_owned: bool| ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "etc/cron.d/backup".into(),
            source: "cron.d".into(),
            rpm_owned,
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let fleet = rows_fleet(&[("a", sched(false)), ("b", sched(true))], |s, t| {
        s.scheduled_tasks = Some(t)
    });
    let job = &fleet.scheduled_tasks.as_ref().unwrap().cron_jobs[0];
    let item = ItemKey {
        kind: RowKind::CronJob,
        key: job.identity_key().into_owned(),
    };
    let advisories = item_advisories(&fleet, &item);
    assert!(
        matches!(
            advisories.as_slice(),
            [
                CarryAdvisory::TiedWinner {
                    winner_hosts: 1,
                    total: 2,
                    tied_count: 1,
                    ..
                },
                CarryAdvisory::PayloadDiffers {
                    winner_hosts: 1,
                    total: 2
                },
            ]
        ),
        "{advisories:?}"
    );
}

/// § 6.2's per-host rule covers every kind with content variants: three
/// hosts whose language environment at one path holds different packages
/// exclude it `per_host_content`, as a config would be.
#[test]
fn language_environments_take_the_per_host_rule() {
    use inspectah_core::types::nonrpm::LanguagePackage;
    let env = |version: &str| NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            name: "myapp-venv".into(),
            path: "/opt/myapp/venv".into(),
            method: "python venv".into(),
            confidence: "high".into(),
            packages: vec![LanguagePackage {
                name: "requests".into(),
                version: version.into(),
                ..Default::default()
            }],
            disposition: Disposition::included(),
            ..Default::default()
        }],
        env_files: vec![],
    };
    let fleet = rows_fleet(
        &[("a", env("2.31")), ("b", env("2.32")), ("c", env("2.33"))],
        |s, n| s.non_rpm_software = Some(n),
    );
    let items = &fleet.non_rpm_software.as_ref().unwrap().items;
    assert_eq!(items.len(), 3, "{items:#?}");
    for item in items {
        assert_eq!(
            item.disposition,
            excluded_with(DefaultReason::PerHostContent),
            "{item:#?}"
        );
    }
}

/// § 6.8: NetworkManager, firewall and kernel-module rows are
/// informational, and their winner advisories are still shown: two hosts
/// holding a row two ways tie, and the payload differs.
#[test]
fn informational_kinds_keep_their_display_advisories() {
    use inspectah_core::aggregate::advisories::item_advisories;
    use inspectah_core::types::kernelboot::KernelModule;
    use inspectah_core::types::network::{FirewallZone, NMConnection, NetworkSection};
    let section = |variant: &str| {
        let mut s = host("x");
        s.network = Some(NetworkSection {
            connections: vec![NMConnection {
                path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
                name: "eth0".into(),
                method: variant.into(),
                disposition: Disposition::informational(),
                ..Default::default()
            }],
            firewall_zones: vec![FirewallZone {
                path: "/etc/firewalld/zones/public.xml".into(),
                name: "public".into(),
                content: variant.into(),
                disposition: Disposition::informational(),
                ..Default::default()
            }],
            ..Default::default()
        });
        s.kernel_boot = Some(KernelBootSection {
            loaded_modules: vec![KernelModule {
                name: "wireguard".into(),
                size: variant.into(),
                disposition: Disposition::informational(),
                ..Default::default()
            }],
            ..Default::default()
        });
        (s.network, s.kernel_boot)
    };
    let fleet = rows_fleet(
        &[("a", section("auto")), ("b", section("manual"))],
        |s, (n, k)| {
            s.network = n;
            s.kernel_boot = k;
        },
    );
    let network = fleet.network.as_ref().unwrap();
    for item in [
        ItemKey {
            kind: RowKind::NmConnection,
            key: network.connections[0].path.clone(),
        },
        ItemKey {
            kind: RowKind::FirewallZone,
            key: network.firewall_zones[0].path.clone(),
        },
        ItemKey {
            kind: RowKind::KernelModule,
            key: "wireguard".into(),
        },
    ] {
        let advisories = item_advisories(&fleet, &item);
        assert!(
            matches!(
                advisories.as_slice(),
                [
                    CarryAdvisory::TiedWinner {
                        winner_hosts: 1,
                        total: 2,
                        tied_count: 1,
                        ..
                    },
                    CarryAdvisory::PayloadDiffers {
                        winner_hosts: 1,
                        total: 2
                    },
                ]
            ),
            "{item:?}: {advisories:?}"
        );
    }
}

/// `grub2-tools` on three hosts: two installed it from a repo, one from
/// the anaconda installer, which classes it as platform plumbing.
fn platform_fleet() -> InspectionSnapshot {
    use inspectah_core::defaults::reasons::LockReason;
    let grub = |source: &str, disposition: Disposition| {
        vec![PackageEntry {
            source_repo: source.into(),
            ..pkg_row("grub2-tools", disposition, false)
        }]
    };
    packages_fleet(&[
        ("a", grub("baseos", Disposition::included())),
        ("b", grub("baseos", Disposition::included())),
        (
            "c",
            grub(
                "anaconda",
                Disposition::Locked {
                    reason: LockReason::InstallerPlatform,
                },
            ),
        ),
    ])
}

/// § 4.6 step 3: `installer_platform` locks a package an anaconda host
/// classed as platform plumbing, whichever host's payload won the merge.
/// Two hosts with a repo payload and one with the anaconda payload still
/// lock it, and the fleet passes the lock check.
#[test]
fn a_platform_package_locks_whichever_payload_wins() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_pipeline::defaults::check_locks;
    let fleet = platform_fleet();
    let pkg = &fleet.rpm.as_ref().unwrap().packages_added[0];
    assert_eq!(pkg.source_repo, "baseos", "the repo payload wins: {pkg:#?}");
    assert_eq!(
        pkg.disposition,
        Disposition::Locked {
            reason: LockReason::InstallerPlatform
        }
    );
    assert_eq!(check_locks(&fleet), Ok(()));
}

/// The lock check reads a fleet's package locks against the hosts'
/// platform facts the merge kept: a missing lock and a lock no host's
/// fact gives are each refused.
#[test]
fn the_lock_check_reads_fleet_package_locks() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_pipeline::defaults::{LockViolation, LockedRow, check_locks};
    let grub = || LockedRow::Package {
        name: "grub2-tools".into(),
        arch: "x86_64".into(),
    };

    let mut missing = platform_fleet();
    missing.rpm.as_mut().unwrap().packages_added[0].disposition = Disposition::included();
    assert_eq!(
        check_locks(&missing),
        Err(LockViolation::NotLocked { item: grub() }),
        "missing lock"
    );

    let no_anaconda = || {
        vec![PackageEntry {
            source_repo: "baseos".into(),
            ..pkg_row("grub2-tools", Disposition::included(), false)
        }]
    };
    let mut wrong = packages_fleet(&[("a", no_anaconda()), ("b", no_anaconda())]);
    assert_eq!(check_locks(&wrong), Ok(()));
    wrong.rpm.as_mut().unwrap().packages_added[0].disposition = Disposition::Locked {
        reason: LockReason::InstallerPlatform,
    };
    assert_eq!(
        check_locks(&wrong),
        Err(LockViolation::LockedWithoutRule { item: grub() }),
        "wrong lock"
    );
}

// ── Packages: explicit on every host (§ 4.4, § 6.3) ─────────────────

/// An added `x86_64` package from `baseos`, included as the collector
/// records it.
fn added(name: &str) -> PackageEntry {
    PackageEntry {
        source_repo: "baseos".into(),
        ..package(name, Disposition::included())
    }
}

/// A host's package section with leaf data: `pkgs` added, `leaves` the
/// explicit ones, `tree` each leaf's recorded auto dependencies (bare
/// names, `x86_64`). Every other package is auto.
fn leaf_rpm(pkgs: &[&str], leaves: &[&str], tree: &[(&str, &[&str])]) -> RpmSection {
    let id = |name: &str| format!("{name}.x86_64");
    RpmSection {
        packages_added: pkgs.iter().map(|p| added(p)).collect(),
        leaf_packages: Some(leaves.iter().map(|p| id(p)).collect()),
        auto_packages: Some(
            pkgs.iter()
                .filter(|p| !leaves.contains(p))
                .map(|p| id(p))
                .collect(),
        ),
        leaf_dep_tree: serde_json::Value::Object(
            tree.iter()
                .map(|(leaf, deps)| {
                    (
                        id(leaf),
                        serde_json::json!(deps.iter().map(|d| id(d)).collect::<Vec<_>>()),
                    )
                })
                .collect(),
        ),
        ..Default::default()
    }
}

/// The fleet of one package section per host, each host written and read
/// back.
fn rpm_fleet(named: &[(&str, RpmSection)]) -> InspectionSnapshot {
    rows_fleet(named, |s, rpm| s.rpm = Some(rpm))
}

/// The merged row of `name`, by `name.arch`.
fn package_row<'a>(fleet: &'a InspectionSnapshot, name: &str) -> &'a PackageEntry {
    let id = format!("{name}.x86_64");
    fleet
        .rpm
        .as_ref()
        .expect("the fleet has a package section")
        .packages_added
        .iter()
        .find(|p| format!("{}.{}", p.name, p.arch) == id)
        .unwrap_or_else(|| panic!("no row for {id}"))
}

fn installed_with(parents: &[&str]) -> Disposition {
    excluded_with(DefaultReason::InstalledWith {
        parents: parents.iter().map(|p| format!("{p}.x86_64")).collect(),
    })
}

/// A package explicit on every host is included, and the row says on how
/// many hosts it is explicit (spec § 6.3).
#[test]
fn explicit_on_every_host_included() {
    let host = || leaf_rpm(&["httpd", "apr"], &["httpd"], &[("httpd", &["apr"])]);
    let fleet = rpm_fleet(&[("a", host()), ("b", host())]);
    let httpd = package_row(&fleet, "httpd");
    assert_eq!(httpd.disposition, Disposition::included());
    let prevalence = httpd.aggregate.as_ref().expect("a fleet row");
    assert_eq!((prevalence.count, prevalence.total), (2, 2));
    assert_eq!(prevalence.explicit_on, Some(2));
}

/// The leaf-only merge is gone (acceptance case "The leaf-only merge"): a
/// package on every host that is explicit on some keeps its row, by
/// `name.arch`, excluded with `installed_with` and the leaves that pull it
/// in, and shows both counts. The hosts that did not install it
/// explicitly are named for the reason.
#[test]
fn explicit_on_some_row_exists() {
    let fleet = rpm_fleet(&[
        (
            "a",
            leaf_rpm(
                &["httpd", "apr", "git"],
                &["httpd", "git"],
                &[("httpd", &["apr"]), ("git", &[])],
            ),
        ),
        (
            "b",
            leaf_rpm(
                &["httpd", "apr", "git"],
                &["httpd"],
                &[("httpd", &["apr", "git"])],
            ),
        ),
    ]);
    let git = package_row(&fleet, "git");
    assert_eq!(git.disposition, installed_with(&["httpd"]));
    let prevalence = git.aggregate.as_ref().expect("a fleet row");
    assert_eq!((prevalence.count, prevalence.total), (2, 2), "on 2/2");
    assert_eq!(prevalence.explicit_on, Some(1), "explicit on 1");
    assert_eq!(
        prevalence.reasons,
        vec![reason_hosts(
            DefaultReason::InstalledWith {
                parents: vec!["httpd.x86_64".into()]
            },
            &["b"]
        )]
    );

    let apr = package_row(&fleet, "apr");
    assert_eq!(apr.disposition, installed_with(&["httpd"]));
    assert_eq!(apr.aggregate.as_ref().unwrap().explicit_on, Some(0));
    assert_eq!(
        package_row(&fleet, "httpd").disposition,
        Disposition::included()
    );
}

/// A host whose scan has no leaf data records no explicit fact: the rule
/// reads nothing from it, and its row contributes as the contributions
/// table says (spec § 4.4).
#[test]
fn host_without_leaf_data_contributes_no_explicit_fact() {
    let no_leaf_data = || RpmSection {
        packages_added: vec![added("httpd"), added("apr")],
        ..Default::default()
    };
    let fleet = rpm_fleet(&[
        (
            "a",
            leaf_rpm(&["httpd", "apr"], &["httpd"], &[("httpd", &["apr"])]),
        ),
        ("b", no_leaf_data()),
    ]);
    let apr = package_row(&fleet, "apr");
    assert_eq!(apr.disposition, installed_with(&["httpd"]));
    let prevalence = apr.aggregate.as_ref().unwrap();
    assert_eq!(prevalence.explicit_on, Some(0));
    assert_eq!(prevalence.included_on, 1, "b contributes its include");
    assert_eq!(
        prevalence.reasons,
        vec![reason_hosts(
            DefaultReason::InstalledWith {
                parents: vec!["httpd.x86_64".into()]
            },
            &["a"]
        )],
        "only the host with leaf data gave the reason"
    );
    assert_eq!(
        package_row(&fleet, "httpd").disposition,
        Disposition::included()
    );

    let fleet = rpm_fleet(&[("a", no_leaf_data()), ("b", no_leaf_data())]);
    let apr = package_row(&fleet, "apr");
    assert_eq!(apr.disposition, Disposition::included());
    assert_eq!(
        apr.aggregate.as_ref().unwrap().explicit_on,
        None,
        "no host recorded the fact"
    );
}

/// What makes `rhcd.service` enabled on a host and `rhc` its owner.
fn with_enabled_rhcd(mut rpm: RpmSection) -> (RpmSection, UnitSection) {
    rpm.file_ownership
        .push(inspectah_core::types::rpm::FileOwnershipEntry {
            package_name: "rhc".into(),
            paths: vec!["/usr/lib/systemd/system/rhcd.service".into()],
        });
    let units = UnitSection {
        inventory: vec![inspectah_core::types::units::UnitInventoryEntry {
            unit: unit_name("rhcd.service"),
            state: UnitState::Enabled,
            preset: Some(PresetDefault::Disable),
        }],
        ..Default::default()
    };
    (rpm, units)
}

fn rpm_and_units_fleet(named: &[(&str, (RpmSection, UnitSection))]) -> InspectionSnapshot {
    rows_fleet(named, |s, (rpm, units)| {
        s.rpm = Some(rpm);
        s.units = Some(units);
    })
}

/// A package that owns a unit enabled on the source hosts is carried by
/// default although it is explicit on no host (spec § 6.3, § 4.6 step 7);
/// without the unit it keeps the `installed_with` host agreement gave it,
/// with no parent: `not_needed` excludes only an included row.
#[test]
fn unit_owner_carried() {
    let host = || with_enabled_rhcd(leaf_rpm(&["httpd", "rhc"], &["httpd"], &[("httpd", &[])]));
    let fleet = rpm_and_units_fleet(&[("a", host()), ("b", host())]);
    assert_eq!(
        package_row(&fleet, "rhc").disposition,
        Disposition::included()
    );

    let no_unit = || leaf_rpm(&["httpd", "rhc"], &["httpd"], &[("httpd", &[])]);
    let fleet = rpm_fleet(&[("a", no_unit()), ("b", no_unit())]);
    assert_eq!(package_row(&fleet, "rhc").disposition, installed_with(&[]));
}

/// A unit owner the image cannot install as it stands, here one whose
/// recorded closure needs a package no repo serves, is excluded with
/// `unit_owner_held` and its hold (spec § 4.5, § 6.3).
#[test]
fn held_owner_unit_owner_held() {
    use inspectah_core::defaults::reasons::OwnerHold;
    let host = || {
        let mut rpm = leaf_rpm(
            &["httpd", "rhc", "vendor-lib"],
            &["httpd"],
            &[("httpd", &[])],
        );
        for pkg in &mut rpm.packages_added {
            if pkg.name == "vendor-lib" {
                pkg.source_repo = String::new();
            }
        }
        rpm.dep_closures = Some(
            [
                ("httpd.x86_64".to_string(), Vec::new()),
                ("rhc.x86_64".to_string(), vec!["vendor-lib.x86_64".into()]),
                ("vendor-lib.x86_64".to_string(), Vec::new()),
            ]
            .into_iter()
            .collect(),
        );
        with_enabled_rhcd(rpm)
    };
    let fleet = rpm_and_units_fleet(&[("a", host()), ("b", host())]);
    assert_eq!(
        package_row(&fleet, "rhc").disposition,
        excluded_with(DefaultReason::UnitOwnerHeld {
            hold: OwnerHold::NoRepo
        })
    );
}

/// A unit owner whose dependency's source-repo lookup failed is held for
/// that, not for a missing repo: nothing shows that no repo serves the
/// dependency, so the reason says the lookup failed and asks for a
/// re-scan, in the disposition and in every surface that gives it.
#[test]
fn held_owner_with_a_failed_lookup_says_the_source_is_unknown() {
    use inspectah_core::types::repo::RepoAttribution;
    use inspectah_pipeline::render::not_carried::{not_carried_notice, not_carried_packages};
    let host = || {
        let mut rpm = leaf_rpm(
            &["httpd", "rhc", "vendor-lib"],
            &["httpd"],
            &[("httpd", &[])],
        );
        for pkg in &mut rpm.packages_added {
            if pkg.name == "vendor-lib" {
                pkg.source_repo = String::new();
                pkg.repo_attribution = RepoAttribution::LookupFailed {
                    cause: Default::default(),
                };
            }
        }
        rpm.dep_closures = Some(
            [
                ("httpd.x86_64".to_string(), Vec::new()),
                ("rhc.x86_64".to_string(), vec!["vendor-lib.x86_64".into()]),
                ("vendor-lib.x86_64".to_string(), Vec::new()),
            ]
            .into_iter()
            .collect(),
        );
        with_enabled_rhcd(rpm)
    };
    let fleet = rpm_and_units_fleet(&[("a", host()), ("b", host())]);
    let disposition = serde_json::to_value(&package_row(&fleet, "rhc").disposition).unwrap();
    assert_eq!(disposition["include"], false, "{disposition}");
    assert_eq!(
        disposition["reason"],
        serde_json::json!({"kind": "unit_owner_held", "hold": "source_repo_unknown"})
    );
    let uploads = Default::default();
    let list = not_carried_packages(&fleet, &uploads);
    let rhc = list
        .iter()
        .find(|p| p.display_name() == "rhc")
        .expect("the held owner is listed");
    let reason = rhc.reason();
    assert!(
        reason.contains("whose repository the scan could not look up"),
        "{reason}"
    );
    assert!(!reason.contains("no enabled repo"), "{reason}");
    let notice = not_carried_notice(&fleet, &uploads).expect("a notice names the held owner");
    assert!(
        format!("{notice:?}").contains("whose repository the scan could not look up"),
        "{notice:?}"
    );
}

/// Excluding a parent leaves its dependency's row as it was: the intent
/// cascade is not taken (spec § 6.3, § 13). Here every host's operator
/// excluded `httpd` in refine.
#[test]
fn excluding_parent_leaves_row_unchanged() {
    let host = |httpd: Disposition| {
        let mut rpm = leaf_rpm(&["httpd", "apr"], &["httpd"], &[("httpd", &["apr"])]);
        rpm.packages_added[0].disposition = httpd;
        rpm
    };
    let untouched = rpm_fleet(&[
        ("a", host(Disposition::included())),
        ("b", host(Disposition::included())),
    ]);
    let edited = Disposition::Decided {
        include: false,
        reason: None,
        edited: true,
    };
    let parent_excluded = rpm_fleet(&[("a", host(edited.clone())), ("b", host(edited))]);
    assert!(
        !package_row(&parent_excluded, "httpd")
            .disposition
            .is_included()
    );
    assert_eq!(
        package_row(&parent_excluded, "apr").disposition,
        package_row(&untouched, "apr").disposition,
    );
    assert_eq!(
        package_row(&parent_excluded, "apr").disposition,
        installed_with(&["httpd"])
    );
}

/// Review focus 2: `redhat.repo` whose content differs on every host, as
/// its per-host certificate paths can make it, loses the per-host content
/// vote. The packages it serves keep their install route: they install by
/// name, are not demoted, and do not fall to `unknown_provenance`.
#[test]
fn per_host_repo_file_keeps_its_packages_routes() {
    use inspectah_core::defaults::reasons::RepoOwnershipCause;
    use inspectah_core::types::repo::{RepoAttribution, RepoId};
    use inspectah_pipeline::render::repoless::{InstallRepos, PackageRoute, route_for};
    const REDHAT_REPO: &str = "/etc/yum.repos.d/redhat.repo";
    const SECTION: &str = "rhel-9-for-x86_64-baseos-rpms";
    let host = |name: &str| RpmSection {
        packages_added: vec![PackageEntry {
            source_repo: SECTION.into(),
            repo_attribution: RepoAttribution::Exact {
                id: RepoId::new(SECTION),
            },
            ..package("tmux", Disposition::included())
        }],
        repo_files: vec![RepoFile {
            path: REDHAT_REPO.into(),
            content: format!(
                "[{SECTION}]\nname=BaseOS\nenabled=1\n\
                 baseurl=https://cdn.redhat.com/content/dist/rhel9/9/x86_64/baseos/os\n\
                 sslclientcert=/etc/pki/entitlement/{name}.pem\n"
            ),
            is_default_repo: true,
            // As the scan leaves a default repo file: the base image's to
            // provide, never copied.
            disposition: excluded_with(DefaultReason::RepoOwnership {
                cause: RepoOwnershipCause::DefaultRepo,
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    let fleet = rpm_fleet(&[("a", host("a")), ("b", host("b")), ("c", host("c"))]);
    let rpm = fleet.rpm.as_ref().unwrap();
    assert_eq!(
        rpm.repo_files.len(),
        3,
        "one variant per host: {:?}",
        rpm.repo_files
    );
    assert_eq!(rpm.selected_repo_files().count(), 1);

    let tmux = package_row(&fleet, "tmux");
    assert_eq!(tmux.disposition, Disposition::included());
    let repos = InstallRepos::of(&fleet, &Default::default());
    assert!(
        matches!(route_for(rpm, &repos, tmux), PackageRoute::ByName),
        "tmux keeps its route"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(
        &fleet,
        &inspectah_core::traits::renderer::RenderContext { target: None },
        dir.path(),
    )
    .expect("the fleet renders");
    let containerfile =
        std::fs::read_to_string(dir.path().join("Containerfile")).expect("a Containerfile");
    assert!(
        containerfile
            .lines()
            .any(|l| l.trim().trim_end_matches('\\').trim() == "tmux"),
        "tmux is on the install line:\n{containerfile}"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| l.starts_with('#') && l.contains("tmux")),
        "no FIXME, TODO or manual step names tmux:\n{containerfile}"
    );

    // One host enabled a section the others' `redhat.repo` lacks, so only
    // an Alternative variant defines it. The file is still the base
    // image's to provide, so its packages keep their install route.
    const EXTRA: &str = "rhel-9-for-x86_64-supplementary-rpms";
    let mut extra = host("shared");
    extra.repo_files[0].content.push_str(&format!(
        "[{EXTRA}]\nname=Supplementary\nenabled=1\n\
         baseurl=https://cdn.redhat.com/content/dist/rhel9/9/x86_64/supplementary/os\n"
    ));
    extra.packages_added.push(PackageEntry {
        source_repo: EXTRA.into(),
        repo_attribution: RepoAttribution::Exact {
            id: RepoId::new(EXTRA),
        },
        ..package("virtio-win", Disposition::included())
    });
    let fleet = rpm_fleet(&[("a", host("shared")), ("b", host("shared")), ("c", extra)]);
    let rpm = fleet.rpm.as_ref().unwrap();
    assert!(
        rpm.selected_repo_files()
            .all(|f| !f.content.contains(EXTRA)),
        "precondition: only the Alternative defines {EXTRA}"
    );
    let repos = InstallRepos::of(&fleet, &Default::default());
    let virtio = package_row(&fleet, "virtio-win");
    assert!(
        matches!(route_for(rpm, &repos, virtio), PackageRoute::ByName),
        "virtio-win keeps its route: {:?}",
        route_for(rpm, &repos, virtio)
    );
    assert_eq!(
        virtio.disposition,
        excluded_with(DefaultReason::NotOnEveryHost),
        "on one host of three, and not repo-less"
    );
}

/// Step 7's `not_needed` excludes only a row host agreement included: a
/// row host agreement excluded with `installed_with` keeps it and its
/// parents (spec § 4.6 step 7, § 6.3). Here `apr`'s parent `mod_ssl` is
/// explicit on host a only, so it is no fleet leaf and nothing the fleet
/// installs pulls `apr` in, yet `apr` was installed with `mod_ssl`.
#[test]
fn installed_with_survives_a_parent_explicit_on_some_hosts() {
    let fleet = rpm_fleet(&[
        (
            "a",
            leaf_rpm(
                &["httpd", "mod_ssl", "apr"],
                &["httpd", "mod_ssl"],
                &[("httpd", &[]), ("mod_ssl", &["apr"])],
            ),
        ),
        (
            "b",
            leaf_rpm(&["httpd", "mod_ssl", "apr"], &["httpd"], &[("httpd", &[])]),
        ),
    ]);
    assert_eq!(
        package_row(&fleet, "apr").disposition,
        installed_with(&["mod_ssl"])
    );
    assert_eq!(
        package_row(&fleet, "mod_ssl").disposition,
        installed_with(&[]),
        "explicit on some hosts and pulled in by nothing: still installed_with"
    );
}

/// A fleet with no common leaves (each host installed a different package
/// explicitly) cannot support the auto class, but a unit owner the image
/// cannot install is still held, and the not-carried list, notice and
/// Containerfile block still name it (spec § 6.3, § 10).
#[test]
fn held_owner_is_noticed_in_a_fleet_with_no_common_leaves() {
    use inspectah_core::defaults::reasons::OwnerHold;
    use inspectah_pipeline::render::not_carried::{not_carried_notice, not_carried_packages};
    let host = |leaf: &str| {
        let mut rpm = leaf_rpm(
            &["httpd", "git", "rhc", "vendor-lib"],
            &[leaf],
            &[(leaf, &[])],
        );
        for pkg in &mut rpm.packages_added {
            if pkg.name == "vendor-lib" {
                pkg.source_repo = String::new();
            }
        }
        rpm.dep_closures = Some(
            [
                ("httpd.x86_64".to_string(), Vec::new()),
                ("git.x86_64".to_string(), Vec::new()),
                ("rhc.x86_64".to_string(), vec!["vendor-lib.x86_64".into()]),
                ("vendor-lib.x86_64".to_string(), Vec::new()),
            ]
            .into_iter()
            .collect(),
        );
        with_enabled_rhcd(rpm)
    };
    let fleet = rpm_and_units_fleet(&[("a", host("httpd")), ("b", host("git"))]);
    let rpm = fleet.rpm.as_ref().unwrap();
    assert_eq!(
        rpm.leaf_packages.as_deref(),
        Some(&[][..]),
        "no common leaves"
    );
    assert_eq!(
        package_row(&fleet, "rhc").disposition,
        excluded_with(DefaultReason::UnitOwnerHeld {
            hold: OwnerHold::NoRepo
        })
    );

    let uploads = Default::default();
    let list = not_carried_packages(&fleet, &uploads);
    assert_eq!(
        list.iter()
            .map(|p| (p.display_name(), p.hold))
            .collect::<Vec<_>>(),
        vec![("rhc".to_string(), Some(OwnerHold::NoRepo))]
    );
    let notice = not_carried_notice(&fleet, &uploads).expect("a notice names the held owner");
    assert!(format!("{notice:?}").contains("rhc"), "{notice:?}");

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(
        &fleet,
        &inspectah_core::traits::renderer::RenderContext { target: None },
        dir.path(),
    )
    .expect("the fleet renders");
    let containerfile =
        std::fs::read_to_string(dir.path().join("Containerfile")).expect("a Containerfile");
    assert!(
        containerfile.contains("# Not carried: ") && containerfile.contains("#   rhc ("),
        "the not-carried block names rhc:\n{containerfile}"
    );
}

/// The fleet's owner exception reaches an anaconda-installed package the
/// installer rules kept: not explicit on any host, it contributes
/// `installed_with` (spec § 4.4), and as the owner of an enabled unit it
/// is carried by default (spec § 6.3).
#[test]
fn kept_anaconda_unit_owner_carried() {
    use inspectah_pipeline::render::not_carried::default_carried_unit_owners;
    let host = || {
        let mut rpm = leaf_rpm(&["httpd", "rhc"], &["httpd"], &[("httpd", &[])]);
        for pkg in &mut rpm.packages_added {
            if pkg.name == "rhc" {
                pkg.source_repo = "anaconda".into();
            }
        }
        with_enabled_rhcd(rpm)
    };
    let fleet = rpm_and_units_fleet(&[("a", host()), ("b", host())]);
    assert_eq!(
        package_row(&fleet, "rhc").disposition,
        Disposition::included()
    );
    assert!(
        default_carried_unit_owners(&fleet, &Default::default()).contains("rhc.x86_64"),
        "the install line names it"
    );
}

/// A section only Alternative variants define, disabled in one host's copy
/// and enabled in another's, is one the enabled host's dnf installed from.
/// The export ships the selected `company.repo`, which lacks it, so the
/// package captured from it loses its route (spec § 6.8): the disabled
/// copy does not stand for the enabled one, whatever their order.
#[test]
fn an_alternative_enabling_a_section_keeps_its_route_lost() {
    use inspectah_core::types::repo::{RepoAttribution, RepoId, SectionId};
    use inspectah_pipeline::render::repoless::{InstallRepos, PackageRoute, route_for};
    const COMPANY_REPO: &str = "/etc/yum.repos.d/company.repo";
    const BASE: &str =
        "[company]\nname=Company\nenabled=1\nbaseurl=https://repo.example.com/company\n";
    let host = |vendor: Option<&str>, packages: Vec<PackageEntry>| RpmSection {
        packages_added: packages,
        repo_files: vec![RepoFile {
            path: COMPANY_REPO.into(),
            content: match vendor {
                None => BASE.to_string(),
                Some(enabled) => format!(
                    "{BASE}[vendor]\nname=Vendor\nbaseurl=https://repo.example.com/vendor\n\
                     enabled={enabled}\n"
                ),
            },
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let vendor_tool = PackageEntry {
        source_repo: "vendor".into(),
        repo_attribution: RepoAttribution::Exact {
            id: RepoId::new("vendor"),
        },
        ..package("vendor-tool", Disposition::included())
    };
    let fleet = rpm_fleet(&[
        ("a", host(None, Vec::new())),
        ("b", host(None, Vec::new())),
        ("c", host(Some("0"), Vec::new())),
        ("d", host(Some("1"), vec![vendor_tool])),
    ]);
    let rpm = fleet.rpm.as_ref().unwrap();
    assert!(
        rpm.selected_repo_files()
            .all(|f| !f.content.contains("[vendor]")),
        "precondition: only Alternatives define [vendor]: {:?}",
        rpm.repo_files
    );
    let repos = InstallRepos::of(&fleet, &Default::default());
    let tool = package_row(&fleet, "vendor-tool");
    assert_eq!(
        route_for(rpm, &repos, tool),
        PackageRoute::LostRepo(SectionId::new("vendor")),
    );
}

/// dnf's file precedence holds among the files one host has: a section a
/// minority host defines in both its `redhat.repo` and its
/// `z-company.repo` is read from `redhat.repo`, which the base image
/// supplies, so the custom copy it shadows is no evidence and the package
/// keeps its route. Only the copies of one path are alternatives.
#[test]
fn a_shadowed_alternative_definition_is_no_evidence() {
    use inspectah_core::defaults::reasons::RepoOwnershipCause;
    use inspectah_core::types::repo::{RepoAttribution, RepoId};
    use inspectah_pipeline::render::repoless::{InstallRepos, PackageRoute, route_for};
    const EXTRA: &str = "[extra]\nname=Extra\nenabled=1\nbaseurl=https://cdn.example.com/extra\n";
    let host = |extra: bool, packages: Vec<PackageEntry>| {
        let with = |base: &str| {
            if extra {
                format!("{base}{EXTRA}")
            } else {
                base.to_string()
            }
        };
        RpmSection {
            packages_added: packages,
            repo_files: vec![
                RepoFile {
                    path: "/etc/yum.repos.d/redhat.repo".into(),
                    content: with(
                        "[rhel-baseos]\nname=BaseOS\nenabled=1\nbaseurl=https://cdn.example.com/baseos\n",
                    ),
                    is_default_repo: true,
                    disposition: excluded_with(DefaultReason::RepoOwnership {
                        cause: RepoOwnershipCause::DefaultRepo,
                    }),
                    ..Default::default()
                },
                RepoFile {
                    path: "/etc/yum.repos.d/z-company.repo".into(),
                    content: with(
                        "[company]\nname=Company\nenabled=1\nbaseurl=https://repo.example.com/company\n",
                    ),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    };
    let extra_tool = PackageEntry {
        source_repo: "extra".into(),
        repo_attribution: RepoAttribution::Exact {
            id: RepoId::new("extra"),
        },
        ..package("extra-tool", Disposition::included())
    };
    let fleet = rpm_fleet(&[
        ("a", host(false, Vec::new())),
        ("b", host(false, Vec::new())),
        ("c", host(true, vec![extra_tool])),
    ]);
    let rpm = fleet.rpm.as_ref().unwrap();
    assert!(
        rpm.selected_repo_files()
            .all(|f| !f.content.contains("[extra]")),
        "precondition: only Alternatives define [extra]: {:?}",
        rpm.repo_files
    );
    let repos = InstallRepos::of(&fleet, &Default::default());
    let tool = package_row(&fleet, "extra-tool");
    assert_eq!(route_for(rpm, &repos, tool), PackageRoute::ByName);
}

// ---------------------------------------------------------------------------
// Units (spec § 6.4, § 6.5 in a fleet, § 4.6 steps 3, 6 and 8)
// ---------------------------------------------------------------------------

/// A unit whose vendor file `owner` owns (`None`: no known owner).
fn owned_unit(name: &str, owner: Option<&str>) -> CarriedUnit {
    let fragment = UnitFragment::Vendor {
        file: unit_name(name),
        owning_package: owner.map(Into::into),
    };
    CarriedUnit::try_from(UnitSubject::new(unit_name(name), fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

/// The preset a state row differs from: a row records a state its preset
/// does not give, so an enabled row's preset disables and the others'
/// enables.
fn preset_against(state: UnitState) -> PresetDefault {
    match state {
        UnitState::Enabled => PresetDefault::Disable,
        UnitState::Disabled | UnitState::Masked => PresetDefault::Enable,
    }
}

/// The preset a unit at its preset has: the one that gives its state.
fn preset_giving(state: UnitState) -> Option<PresetDefault> {
    match state {
        UnitState::Enabled => Some(PresetDefault::Enable),
        UnitState::Disabled => Some(PresetDefault::Disable),
        UnitState::Masked => None,
    }
}

/// A state row as `decide_host` writes it.
fn unit_row(name: &str, owner: Option<&str>, state: UnitState) -> UnitStateChange {
    use inspectah_core::defaults::rules::{UnitFacts, decide_unit};
    let mut change =
        UnitStateChange::new(owned_unit(name, owner), state, Some(preset_against(state))).unwrap();
    change.disposition = decide_unit(&UnitFacts::of(&change));
    change
}

/// A host's unit section as the scan writes it: each row with its
/// inventory entry, and each unit at its preset with an inventory entry
/// alone. An incompatible unit keeps its enabled entry, as `decide_host`
/// keeps it (§ 6.5, decision 57).
fn unit_section(rows: Vec<UnitStateChange>, at_preset: &[(&str, UnitState)]) -> UnitSection {
    use inspectah_core::types::units::UnitInventoryEntry;
    let mut inventory: Vec<UnitInventoryEntry> = rows
        .iter()
        .map(|row| UnitInventoryEntry {
            unit: row.unit().name().clone(),
            state: row.current_state(),
            preset: row.default_state,
        })
        .collect();
    inventory.extend(at_preset.iter().map(|(unit, state)| UnitInventoryEntry {
        unit: unit_name(unit),
        state: *state,
        preset: preset_giving(*state),
    }));
    UnitSection {
        state_changes: rows,
        inventory,
        ..Default::default()
    }
}

/// The fleet of one unit section per host, each host written and read
/// back.
fn units_fleet(named: &[(&str, UnitSection)]) -> InspectionSnapshot {
    rows_fleet(named, |s, units| s.units = Some(units))
}

/// The merged state row of `unit`.
fn state_row<'a>(fleet: &'a InspectionSnapshot, unit: &str) -> &'a UnitStateChange {
    let units = fleet.units.as_ref().expect("the fleet has a unit section");
    let rows: Vec<&UnitStateChange> = units
        .state_changes
        .iter()
        .filter(|c| c.unit().name().as_str() == unit)
        .collect();
    assert_eq!(rows.len(), 1, "one merged row for {unit}: {rows:#?}");
    rows[0]
}

fn unit_item(unit: &str) -> ItemKey {
    ItemKey {
        kind: RowKind::UnitState,
        key: unit.into(),
    }
}

fn hosts(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_string()).collect()
}

/// § 6.4: a unit's state is a payload with a winner. Every host that has
/// the unit votes with its state; a host at its preset has no state row
/// and votes from its inventory. The row is on every host that has the
/// unit, carries the winning state, and records the other states' counts.
#[test]
fn unit_state_most_prevalent_with_preset_votes() {
    use UnitState::{Disabled, Enabled};
    let enabled = || unit_section(vec![unit_row("app.service", None, Enabled)], &[]);
    let at_preset = || unit_section(Vec::new(), &[("app.service", Disabled)]);

    // Enabled on two hosts, at a disabled preset on the third: enabled,
    // present on 3/3, `payload_differs`, included.
    let fleet = units_fleet(&[("a", enabled()), ("b", enabled()), ("c", at_preset())]);
    let row = state_row(&fleet, "app.service");
    assert_eq!(row.current_state(), Enabled);
    let p = row.aggregate.as_ref().unwrap();
    assert_eq!((p.count, p.total), (3, 3), "{p:?}");
    assert_eq!(p.payload_hosts, Some(hosts(&["a", "b"])));
    assert_eq!(p.other_payload_counts, vec![1]);
    assert_eq!(row.disposition, Disposition::included());
    assert_eq!(
        inspectah_core::aggregate::advisories::item_advisories(&fleet, &unit_item("app.service")),
        vec![CarryAdvisory::PayloadDiffers {
            winner_hosts: 2,
            total: 3
        }]
    );

    // Enabled on one host, at a disabled preset on two: the preset hosts'
    // votes win, so the row carries the disabled state, from whichever
    // host holds the row.
    for names in [["a", "b", "c"], ["c", "a", "b"]] {
        let fleet = units_fleet(&[
            (names[0], enabled()),
            (names[1], at_preset()),
            (names[2], at_preset()),
        ]);
        let row = state_row(&fleet, "app.service");
        assert_eq!(row.current_state(), Disabled, "{names:?}");
        let p = row.aggregate.as_ref().unwrap();
        assert_eq!((p.count, p.total), (3, 3), "{names:?}: {p:?}");
        let mut winners = hosts(&names[1..]);
        winners.sort();
        assert_eq!(p.payload_hosts, Some(winners), "{names:?}");
        assert_eq!(p.other_payload_counts, vec![1], "{names:?}");
        assert_eq!(row.disposition, Disposition::included(), "{names:?}");
    }

    // A host that does not have the unit at all is absent: 2/3,
    // `not_on_every_host`.
    let fleet = units_fleet(&[
        ("a", enabled()),
        ("b", at_preset()),
        ("c", unit_section(Vec::new(), &[])),
    ]);
    let row = state_row(&fleet, "app.service");
    let p = row.aggregate.as_ref().unwrap();
    assert_eq!((p.count, p.total), (2, 3), "{p:?}");
    assert_eq!(
        row.disposition,
        excluded_with(DefaultReason::NotOnEveryHost)
    );
}

/// § 6.4's ties: enabled beats anything, and disabled beats masked, in
/// both hostname orders, whether the tied states come from rows or from a
/// preset host's inventory. A tie is shown as one (`tied_winner`).
#[test]
fn unit_state_tie_rules() {
    use UnitState::{Disabled, Enabled, Masked};
    let row = |state| unit_section(vec![unit_row("app.service", None, state)], &[]);
    let preset = |state| unit_section(Vec::new(), &[("app.service", state)]);
    let cases: Vec<(&str, UnitSection, UnitSection, UnitState)> = vec![
        (
            "enabled beats disabled",
            row(Enabled),
            row(Disabled),
            Enabled,
        ),
        ("enabled beats masked", row(Enabled), row(Masked), Enabled),
        (
            "disabled beats masked",
            row(Disabled),
            row(Masked),
            Disabled,
        ),
        (
            "a preset enable beats a disable",
            preset(Enabled),
            row(Disabled),
            Enabled,
        ),
        (
            "a preset disable beats a mask",
            preset(Disabled),
            row(Masked),
            Disabled,
        ),
    ];
    for (label, first, second, winner) in cases {
        for (a, b) in [(&first, &second), (&second, &first)] {
            let fleet = units_fleet(&[("a", a.clone()), ("b", b.clone())]);
            let merged = state_row(&fleet, "app.service");
            assert_eq!(merged.current_state(), winner, "{label}");
            let advisories = inspectah_core::aggregate::advisories::item_advisories(
                &fleet,
                &unit_item("app.service"),
            );
            assert!(
                matches!(
                    advisories.first(),
                    Some(CarryAdvisory::TiedWinner {
                        tied_count: 1,
                        winner_hosts: 1,
                        total: 2,
                        ..
                    })
                ),
                "{label}: {advisories:?}"
            );
        }
    }
}

/// § 6.4 and § 4.6 step 8: a state row no host edited is included when
/// its unit will exist in the image, by the packages steps 6 and 7
/// decided, and otherwise excluded with `unit_not_in_image` naming the
/// package.
#[test]
fn state_row_follows_its_package() {
    use UnitState::Enabled;
    let rhcd = |disposition: Option<Disposition>| {
        let mut row = unit_row("rhcd.service", Some("rhc"), Enabled);
        if let Some(d) = disposition {
            row.disposition = d;
        }
        unit_section(vec![row], &[])
    };
    let fleet_of = |named: Vec<(&'static str, RpmSection, UnitSection)>| {
        rows_fleet(
            &named
                .into_iter()
                .map(|(n, r, u)| (n, (r, u)))
                .collect::<Vec<_>>(),
            |s, (rpm, units)| {
                s.rpm = Some(rpm);
                s.units = Some(units);
            },
        )
    };
    let edited_out = |mut rpm: RpmSection, name: &str| {
        for pkg in &mut rpm.packages_added {
            if pkg.name == name {
                pkg.disposition = pkg.disposition.with_edit(false);
            }
        }
        rpm
    };

    // Named: the owner is explicit on every host, so it is installed.
    let named = || leaf_rpm(&["rhc"], &["rhc"], &[("rhc", &[])]);
    let fleet = fleet_of(vec![("a", named(), rhcd(None)), ("b", named(), rhcd(None))]);
    assert!(package_row(&fleet, "rhc").disposition.is_included());
    assert_eq!(
        state_row(&fleet, "rhcd.service").disposition,
        Disposition::included(),
        "named"
    );

    // Not in the image: every host's operator excluded the owner.
    let out = || edited_out(named(), "rhc");
    let fleet = fleet_of(vec![("a", out(), rhcd(None)), ("b", out(), rhcd(None))]);
    assert!(!package_row(&fleet, "rhc").disposition.is_included());
    assert_eq!(
        state_row(&fleet, "rhcd.service").disposition,
        excluded_with(DefaultReason::UnitNotInImage {
            package: Some("rhc".into())
        }),
        "not in the image"
    );

    // Pulled in: the owner is excluded, but an included leaf depends on it.
    let pulled = || {
        edited_out(
            leaf_rpm(&["httpd", "rhc"], &["httpd"], &[("httpd", &["rhc"])]),
            "rhc",
        )
    };
    let fleet = fleet_of(vec![
        ("a", pulled(), rhcd(None)),
        ("b", pulled(), rhcd(None)),
    ]);
    assert!(!package_row(&fleet, "rhc").disposition.is_included());
    assert_eq!(
        state_row(&fleet, "rhcd.service").disposition,
        Disposition::included(),
        "pulled in"
    );

    // An owner no host added is in the base image.
    let base = || leaf_rpm(&["httpd"], &["httpd"], &[("httpd", &[])]);
    let fleet = fleet_of(vec![("a", base(), rhcd(None)), ("b", base(), rhcd(None))]);
    assert_eq!(
        state_row(&fleet, "rhcd.service").disposition,
        Disposition::included(),
        "base image owner"
    );

    // A host edited the state row: step 6's host agreement decides it
    // (both hosts included it), not step 8, so the row stays included
    // although its owner is out.
    let fleet = fleet_of(vec![
        (
            "a",
            out(),
            rhcd(Some(Disposition::included().with_edit(true))),
        ),
        ("b", out(), rhcd(None)),
    ]);
    assert_eq!(
        state_row(&fleet, "rhcd.service").disposition,
        Disposition::included(),
        "edited"
    );
}

/// § 6.5 in a fleet, on the presets Gate A measured on RHEL 9.8 and 10.2:
/// `dnf-makecache.timer` is enabled by preset, `dnf-makecache.service` is
/// static, and `packagekit.service` exists only where a host installed
/// `PackageKit` (here at a disabled preset). Each rule is judged on the
/// winning state, never read from a host's own lock.
#[test]
fn incompatible_service_fleet_rows() {
    use UnitState::{Disabled, Enabled, Masked};
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_core::types::units::SystemdDropIn;
    let locked = Disposition::Locked {
        reason: LockReason::IncompatibleService,
    };
    let timer = |state| unit_row("dnf-makecache.timer", Some("dnf"), state);
    let pk = |state| unit_row("packagekit.service", Some("PackageKit"), state);
    let pk_rpm = || leaf_rpm(&["PackageKit"], &["PackageKit"], &[("PackageKit", &[])]);
    let with_rpm = |named: Vec<(&'static str, UnitSection)>| {
        rows_fleet(
            &named
                .into_iter()
                .map(|(n, u)| (n, (pk_rpm(), u)))
                .collect::<Vec<_>>(),
            |s, (rpm, units)| {
                s.rpm = Some(rpm);
                s.units = Some(units);
            },
        )
    };

    // A state row that enables one: locked. Its drop-in is an ordinary
    // row, included.
    let enabling = || {
        let mut units = unit_section(vec![pk(Enabled)], &[]);
        units.drop_ins.push(SystemdDropIn {
            unit: "packagekit.service".into(),
            path: "/etc/systemd/system/packagekit.service.d/override.conf".into(),
            content: "[Service]\nNice=10\n".into(),
            ..Default::default()
        });
        units
    };
    let fleet = with_rpm(vec![
        ("a", enabling()),
        ("b", enabling()),
        ("c", enabling()),
    ]);
    assert_eq!(state_row(&fleet, "packagekit.service").disposition, locked);
    let units = fleet.units.as_ref().unwrap();
    assert_eq!(units.drop_ins.len(), 1);
    assert_eq!(
        units.drop_ins[0].disposition,
        Disposition::included(),
        "drop-in"
    );
    assert!(
        units
            .enabled_on_any_host
            .iter()
            .any(|u| u.as_str() == "packagekit.service"),
        "the inventory keeps an incompatible unit's entry; the package-owner \
         rule, not the inventory, keeps it from counting as enabled"
    );

    // A state row that disables or masks one: ordinary, included.
    for state in [Disabled, Masked] {
        let section = || unit_section(vec![timer(state)], &[]);
        let fleet = units_fleet(&[("a", section()), ("b", section()), ("c", section())]);
        assert_eq!(
            state_row(&fleet, "dnf-makecache.timer").disposition,
            Disposition::included(),
            "{state:?}"
        );
    }

    // Judged on the winning state: one host enables PackageKit's unit and
    // two leave it at its disabled preset. The winner is disabled, so the
    // row is ordinary, with `payload_differs`, and included: the unit's
    // package is in the image.
    let at_preset = || unit_section(Vec::new(), &[("packagekit.service", Disabled)]);
    let fleet = with_rpm(vec![
        ("a", unit_section(vec![pk(Enabled)], &[])),
        ("b", at_preset()),
        ("c", at_preset()),
    ]);
    let row = state_row(&fleet, "packagekit.service");
    assert_eq!(row.current_state(), Disabled);
    assert_eq!(row.disposition, Disposition::included());

    // And the reverse: two enable it, one leaves it at its preset. The
    // winner enables it, so the row is locked.
    let fleet = with_rpm(vec![
        ("a", unit_section(vec![pk(Enabled)], &[])),
        ("b", unit_section(vec![pk(Enabled)], &[])),
        ("c", at_preset()),
    ]);
    let row = state_row(&fleet, "packagekit.service");
    assert_eq!(row.current_state(), Enabled);
    assert_eq!(row.disposition, locked);
}

/// § 6.5's first bullet, decision 57: a stock host leaves
/// `dnf-makecache.timer` at its enabled preset, and `decide_host` keeps
/// that enabled entry in its inventory, so the host casts its preset vote
/// under § 6.4. Two hosts disabling the timer beside one stock host give
/// disabled on 3 of 3, included.
#[test]
fn stock_host_casts_preset_vote() {
    use UnitState::{Disabled, Enabled};
    use inspectah_pipeline::defaults::decide_host;
    let decided = |name: &str, units: UnitSection| {
        let mut snapshot = host(name);
        snapshot.units = Some(units);
        decide_host(&mut snapshot);
        written_and_read(&snapshot)
    };
    let disabling = || {
        unit_section(
            vec![unit_row("dnf-makecache.timer", Some("dnf"), Disabled)],
            &[],
        )
    };
    let stock = unit_section(Vec::new(), &[("dnf-makecache.timer", Enabled)]);
    let fleet = fleet(vec![
        decided("a", disabling()),
        decided("b", disabling()),
        decided("c", stock),
    ]);
    let row = state_row(&fleet, "dnf-makecache.timer");
    assert_eq!(row.current_state(), Disabled);
    let p = row.aggregate.as_ref().unwrap();
    assert_eq!((p.count, p.total), (3, 3), "{p:?}");
    assert_eq!(row.disposition, Disposition::included());
}

/// § 12.1's precedence test, rows 1 and 6.
#[test]
fn fleet_rule_precedence_matrix_unit_rows() {
    use UnitState::{Disabled, Enabled};

    // Row 1: one host enables an incompatible unit and two disable it. The
    // winning state is disabled, so step 3 does not lock it: an ordinary
    // state row, included because the unit will exist in the image, with
    // `payload_differs`.
    let pk_rpm = || leaf_rpm(&["PackageKit"], &["PackageKit"], &[("PackageKit", &[])]);
    let at_preset = || unit_section(Vec::new(), &[("packagekit.service", Disabled)]);
    let enabling = || {
        unit_section(
            vec![unit_row("packagekit.service", Some("PackageKit"), Enabled)],
            &[],
        )
    };
    let fleet = rows_fleet(
        &[
            ("a", (pk_rpm(), enabling())),
            ("b", (pk_rpm(), at_preset())),
            ("c", (pk_rpm(), at_preset())),
        ],
        |s, (rpm, units)| {
            s.rpm = Some(rpm);
            s.units = Some(units);
        },
    );
    let row = state_row(&fleet, "packagekit.service");
    assert_eq!(row.current_state(), Disabled, "row 1");
    assert_eq!(row.disposition, Disposition::included(), "row 1");
    assert_eq!(
        inspectah_core::aggregate::advisories::item_advisories(
            &fleet,
            &unit_item("packagekit.service")
        ),
        vec![CarryAdvisory::PayloadDiffers {
            winner_hosts: 2,
            total: 3
        }],
        "row 1"
    );

    // Row 6: every host has `dnf-automatic.timer` enabled, untouched, and
    // its package will be in the image: each host contributes
    // `runtime_updater` (step 6), and step 8 does not reach the row.
    let updater_rpm = || {
        leaf_rpm(
            &["dnf-automatic"],
            &["dnf-automatic"],
            &[("dnf-automatic", &[])],
        )
    };
    let updater = || {
        unit_section(
            vec![unit_row(
                "dnf-automatic.timer",
                Some("dnf-automatic"),
                Enabled,
            )],
            &[],
        )
    };
    let fleet = rows_fleet(
        &[
            ("a", (updater_rpm(), updater())),
            ("b", (updater_rpm(), updater())),
        ],
        |s, (rpm, units)| {
            s.rpm = Some(rpm);
            s.units = Some(units);
        },
    );
    assert!(
        package_row(&fleet, "dnf-automatic")
            .disposition
            .is_included()
    );
    assert_eq!(
        state_row(&fleet, "dnf-automatic.timer").disposition,
        excluded_with(DefaultReason::RuntimeUpdater),
        "row 6"
    );
}

/// A state row on a unit whose file is `fragment`.
fn fragment_row(name: &str, fragment: UnitFragment, state: UnitState) -> UnitStateChange {
    use inspectah_core::defaults::rules::{UnitFacts, decide_unit};
    let unit = CarriedUnit::try_from(UnitSubject::new(unit_name(name), fragment).unwrap())
        .expect("a test unit is carried");
    let mut change = UnitStateChange::new(unit, state, Some(preset_against(state))).unwrap();
    change.disposition = decide_unit(&UnitFacts::of(&change));
    change
}

/// The merged inventory entry of `unit`.
fn inventory_state(fleet: &InspectionSnapshot, unit: &str) -> UnitState {
    fleet
        .units
        .as_ref()
        .expect("the fleet has a unit section")
        .inventory
        .iter()
        .find(|e| e.unit.as_str() == unit)
        .unwrap_or_else(|| panic!("no inventory entry for {unit}"))
        .state
}

/// § 6.4: a state that wins only by preset hosts' votes is the row's
/// state, whichever host's row the merged row is built from. A row whose
/// unit has no file (a mask) cannot carry an enable, so the merged row
/// comes from a row that can. With none, the row keeps the winning state,
/// its counts and its advisory on an `Unrecorded` fragment: no host
/// recorded the file, so step 8 finds neither a carried file nor a
/// package and excludes it with `unit_not_in_image`, no package named.
#[test]
fn a_preset_winner_is_never_replaced_by_a_losing_state() {
    use UnitState::{Disabled, Enabled, Masked};
    let mask = || {
        unit_section(
            vec![fragment_row("app.service", UnitFragment::Absent, Masked)],
            &[],
        )
    };
    let at_preset = || unit_section(Vec::new(), &[("app.service", Enabled)]);
    let disabled = || unit_section(vec![unit_row("app.service", None, Disabled)], &[]);

    // One host masks the name with no unit file, two are at an enabled
    // preset: enabled wins 2 to 1.
    for names in [["a", "b", "c"], ["c", "a", "b"]] {
        let fleet = units_fleet(&[
            (names[0], mask()),
            (names[1], at_preset()),
            (names[2], at_preset()),
        ]);
        let row = state_row(&fleet, "app.service");
        assert_eq!(row.current_state(), Enabled, "{names:?}");
        assert!(
            matches!(
                row.unit(),
                CarriedUnit::Ordinary(unit) if *unit.fragment() == UnitFragment::Unrecorded { owner: None }
            ),
            "{names:?}: {row:?}"
        );
        assert_eq!(row.default_state, Some(PresetDefault::Enable), "{names:?}");
        let p = row.aggregate.as_ref().unwrap();
        assert_eq!((p.count, p.total), (3, 3), "{names:?}: {p:?}");
        let mut winners = hosts(&names[1..]);
        winners.sort();
        assert_eq!(p.payload_hosts, Some(winners), "{names:?}");
        assert_eq!(p.other_payload_counts, vec![1], "{names:?}");
        // The mask host's untouched row includes; the preset hosts make no
        // decision.
        assert_eq!(tallies(p), (1, 0, 2, None, Vec::new()), "{names:?}: {p:?}");
        assert_eq!(
            inspectah_core::aggregate::advisories::item_advisories(
                &fleet,
                &unit_item("app.service")
            ),
            vec![CarryAdvisory::PayloadDiffers {
                winner_hosts: 2,
                total: 3
            }],
            "{names:?}"
        );
        assert_eq!(
            row.disposition,
            excluded_with(DefaultReason::UnitNotInImage { package: None }),
            "{names:?}"
        );
        assert_eq!(inventory_state(&fleet, "app.service"), Enabled, "{names:?}");
    }

    // The first row by hostname is the mask; another host's disabled row
    // has a unit file, so the enable is carried on it: 5/5, enabled on 3.
    let fleet = units_fleet(&[
        ("a", mask()),
        ("b", disabled()),
        ("c", at_preset()),
        ("d", at_preset()),
        ("e", at_preset()),
    ]);
    let row = state_row(&fleet, "app.service");
    assert_eq!(row.current_state(), Enabled);
    assert!(matches!(
        row.unit(),
        CarriedUnit::Ordinary(unit) if matches!(unit.fragment(), UnitFragment::Vendor { .. })
    ));
    let p = row.aggregate.as_ref().unwrap();
    assert_eq!((p.count, p.total), (5, 5), "{p:?}");
    assert_eq!(p.payload_hosts, Some(hosts(&["c", "d", "e"])));
    assert_eq!(p.other_payload_counts, vec![1, 1]);
}

/// § 4.4: a host at its preset has no state row and is present, so it
/// makes no decision and does not veto. The row's tallies count it.
#[test]
fn a_preset_host_counts_as_no_decision() {
    use UnitState::{Disabled, Enabled};
    let enabled = || unit_section(vec![unit_row("app.service", None, Enabled)], &[]);
    let at_preset = || unit_section(Vec::new(), &[("app.service", Disabled)]);
    let fleet = units_fleet(&[("a", enabled()), ("b", enabled()), ("c", at_preset())]);
    let row = state_row(&fleet, "app.service");
    let p = row.aggregate.as_ref().unwrap();
    assert_eq!((p.count, p.total), (3, 3), "{p:?}");
    assert_eq!(tallies(p), (2, 0, 1, None, Vec::new()), "{p:?}");
    assert_eq!(row.disposition, Disposition::included());
}

/// § 4.6 step 8 reads presence from the packages and from the unit files
/// the export carries: a local or shadowed unit whose own file is excluded
/// is in the image only when a package in the image provides it.
#[test]
fn step_8_reads_the_carried_unit_file() {
    use UnitState::Enabled;
    let local = || UnitFragment::Local {
        file: unit_name("app.service"),
    };
    let shadowed = || UnitFragment::Shadowed {
        file: unit_name("app.service"),
        owning_package: Some("rhc".into()),
    };
    let unit_file = |include: bool| ConfigSection {
        files: vec![ConfigFileEntry {
            path: "/etc/systemd/system/app.service".into(),
            content: "[Service]\nExecStart=/usr/bin/app\n[Install]\nWantedBy=multi-user.target\n"
                .into(),
            disposition: Disposition::included().with_edit(include),
            ..Default::default()
        }],
        withheld: Vec::new(),
    };
    let rpm = |owner_in: bool| {
        let mut rpm = leaf_rpm(&["rhc"], &["rhc"], &[("rhc", &[])]);
        if !owner_in {
            for pkg in &mut rpm.packages_added {
                pkg.disposition = pkg.disposition.with_edit(false);
            }
        }
        rpm
    };
    let decided = |fragment: UnitFragment, file_in: bool, owner_in: bool| {
        let host = || {
            (
                rpm(owner_in),
                unit_file(file_in),
                unit_section(
                    vec![fragment_row("app.service", fragment.clone(), Enabled)],
                    &[],
                ),
            )
        };
        let fleet = rows_fleet(
            &[("a", host()), ("b", host())],
            |s, (rpm, config, units)| {
                s.rpm = Some(rpm);
                s.config = Some(config);
                s.units = Some(units);
            },
        );
        state_row(&fleet, "app.service").disposition.clone()
    };
    let not_in_image = |package: Option<&str>| {
        excluded_with(DefaultReason::UnitNotInImage {
            package: package.map(Into::into),
        })
    };
    assert_eq!(
        decided(local(), true, true),
        Disposition::included(),
        "local, carried"
    );
    assert_eq!(
        decided(local(), false, true),
        not_in_image(None),
        "local, not carried"
    );
    assert_eq!(
        decided(shadowed(), true, false),
        Disposition::included(),
        "shadow carried"
    );
    assert_eq!(
        decided(shadowed(), false, true),
        Disposition::included(),
        "shadow excluded, the package's file is in the image"
    );
    assert_eq!(
        decided(shadowed(), false, false),
        not_in_image(Some("rhc")),
        "shadow excluded, package out"
    );
    // A shadow whose vendor file has no known owner: with the shadow
    // excluded, no carried file and no known package put the unit in the
    // image.
    let unowned_shadow = || UnitFragment::Shadowed {
        file: unit_name("app.service"),
        owning_package: None,
    };
    assert_eq!(
        decided(unowned_shadow(), true, true),
        Disposition::included(),
        "unowned shadow carried"
    );
    assert_eq!(
        decided(unowned_shadow(), false, true),
        not_in_image(None),
        "unowned shadow excluded"
    );
    // A vendor unit whose owner is unknown keeps the earlier reading: its
    // file is taken to be the base image's.
    let unowned_vendor = || UnitFragment::Vendor {
        file: unit_name("app.service"),
        owning_package: None,
    };
    assert_eq!(
        decided(unowned_vendor(), false, true),
        Disposition::included(),
        "unowned vendor"
    );
}

/// The merged unit inventory, which the README's service counts and
/// refine's reference view read, breaks a tie as the state rows do:
/// enabled, then disabled, then masked, in either hostname order.
#[test]
fn the_merged_inventory_breaks_ties_as_the_state_rows_do() {
    use UnitState::{Disabled, Enabled, Masked};
    let preset = |state| unit_section(Vec::new(), &[("app.service", state)]);
    for (first, second, winner) in [
        (Disabled, Enabled, Enabled),
        (Masked, Enabled, Enabled),
        (Masked, Disabled, Disabled),
    ] {
        for (a, b) in [(first, second), (second, first)] {
            let fleet = units_fleet(&[("a", preset(a)), ("b", preset(b))]);
            assert_eq!(
                inventory_state(&fleet, "app.service"),
                winner,
                "{a:?} beside {b:?}"
            );
        }
    }
}

/// § 6.4 and § 4.6 step 8 for an `Unrecorded` row: the preset hosts'
/// file ownership data names the package that owns the unit's vendor
/// file, and the row follows that package like a vendor unit's. One host
/// masks the name with no unit file; two are at an enabled preset.
#[test]
fn an_unrecorded_row_follows_the_package_that_owns_its_file() {
    use UnitState::{Enabled, Masked};
    use inspectah_core::types::rpm::FileOwnershipEntry;
    use inspectah_core::types::units::VendorOwner;
    use inspectah_pipeline::render::configtree::staged_writes;
    use inspectah_pipeline::render::unit_plan::{plan_units, unit_state_lines};
    let mask = || {
        unit_section(
            vec![fragment_row("app.service", UnitFragment::Absent, Masked)],
            &[],
        )
    };
    let at_preset = || unit_section(Vec::new(), &[("app.service", Enabled)]);
    let owning = |mut rpm: RpmSection| {
        rpm.file_ownership = vec![FileOwnershipEntry {
            package_name: "rhc".into(),
            paths: vec!["/usr/lib/systemd/system/app.service".into()],
        }];
        rpm
    };
    let fleet_of = |rpm: &dyn Fn() -> RpmSection, owned: bool| {
        let preset_rpm = || if owned { owning(rpm()) } else { rpm() };
        rows_fleet(
            &[
                ("a", (rpm(), mask())),
                ("b", (preset_rpm(), at_preset())),
                ("c", (preset_rpm(), at_preset())),
            ],
            |s, (rpm, units)| {
                s.rpm = Some(rpm);
                s.units = Some(units);
            },
        )
    };
    let owner = UnitFragment::Unrecorded {
        owner: Some(VendorOwner {
            file: unit_name("app.service"),
            owning_package: "rhc".into(),
        }),
    };
    let fragment = |row: &UnitStateChange| match row.unit() {
        CarriedUnit::Ordinary(unit) => unit.fragment().clone(),
        CarriedUnit::PackagedStorage(_) => panic!("an ordinary unit"),
    };
    let unit_lines = |fleet: &InspectionSnapshot| {
        let plan = plan_units(fleet, &staged_writes(fleet), &Default::default());
        unit_state_lines(&plan)
    };

    // The owner is the base image's (no host added it): in the image, so
    // the row is included in its winning state and the enable is planned.
    let fleet = fleet_of(&RpmSection::default, true);
    let row = state_row(&fleet, "app.service");
    assert_eq!(row.current_state(), Enabled);
    assert_eq!(fragment(row), owner);
    assert_eq!(row.disposition, Disposition::included(), "base image owner");
    // These hosts record no dependency closures, so dnf may or may not
    // install the owner: the enable is planned, plain (decision 9).
    let lines = unit_lines(&fleet);
    assert!(
        lines.contains(&"RUN systemctl enable -- app.service".to_owned()),
        "base image owner: {lines:?}"
    );

    // The owner is named on every host: in the image, included.
    let named = || leaf_rpm(&["rhc"], &["rhc"], &[("rhc", &[])]);
    let fleet = fleet_of(&named, true);
    let row = state_row(&fleet, "app.service");
    assert_eq!(fragment(row), owner);
    assert_eq!(row.disposition, Disposition::included(), "named owner");
    // The owner is certainly installed: a plain enable.
    assert_eq!(
        unit_lines(&fleet),
        ["RUN systemctl enable -- app.service"],
        "named owner"
    );

    // Every host's operator excluded the owner: not in the image.
    let out = || {
        let mut rpm = named();
        for pkg in &mut rpm.packages_added {
            pkg.disposition = pkg.disposition.with_edit(false);
        }
        rpm
    };
    let fleet = fleet_of(&out, true);
    assert_eq!(
        state_row(&fleet, "app.service").disposition,
        excluded_with(DefaultReason::UnitNotInImage {
            package: Some("rhc".into())
        }),
        "owner excluded"
    );

    // No host's package data names an owner: not in the image, no
    // package named.
    let fleet = fleet_of(&RpmSection::default, false);
    let row = state_row(&fleet, "app.service");
    assert_eq!(fragment(row), UnitFragment::Unrecorded { owner: None });
    assert_eq!(
        row.disposition,
        excluded_with(DefaultReason::UnitNotInImage { package: None }),
        "no owner"
    );
}

// ---------------------------------------------------------------------------
// § 6.9 machine state: precedence rows 3 to 5, and the lock check
// ---------------------------------------------------------------------------

const HOSTNQN: &str = "/etc/nvme/hostnqn";
const SYSPURPOSE: &str = "/etc/rhsm/syspurpose/syspurpose.json";

/// A host's machine-state row at `path` for `member`: its content and
/// whether the host's operator included it.
fn machine_state_row(
    path: &str,
    member: inspectah_core::types::machine_state::CarriableMember,
    content: &str,
    included: bool,
) -> ConfigFileEntry {
    let scan = Disposition::decided(false, Some(DefaultReason::MachineState { member }));
    ConfigFileEntry {
        path: path.into(),
        kind: inspectah_core::types::config::ConfigFileKind::Unowned,
        content: content.into(),
        disposition: if included { scan.with_edit(true) } else { scan },
        ..Default::default()
    }
}

/// The fleet of one machine-state row per host (or none), each host
/// written and read back, decided, written and read back.
fn machine_state_fleet(
    path: &str,
    member: inspectah_core::types::machine_state::CarriableMember,
    hosts: &[(&str, Option<(&str, bool)>)],
) -> InspectionSnapshot {
    let hosts = hosts
        .iter()
        .map(|(name, row)| {
            let mut snapshot = host(name);
            snapshot.config = Some(ConfigSection {
                files: row
                    .map(|(content, included)| machine_state_row(path, member, content, included))
                    .into_iter()
                    .collect(),
                withheld: Vec::new(),
            });
            written_and_read(&snapshot)
        })
        .collect();
    written_and_read(&fleet(hosts))
}

fn rows_at<'a>(fleet: &'a InspectionSnapshot, path: &str) -> Vec<&'a ConfigFileEntry> {
    fleet
        .config
        .iter()
        .flat_map(|c| &c.files)
        .filter(|f| f.path == path)
        .collect()
}

/// § 12.1's precedence test, rows 3 to 5 (§ 4.6 steps 3 and 4).
#[test]
fn fleet_rule_precedence_matrix_machine_state() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_core::types::machine_state::{CarriableMember, OverrideLevel};
    let nvme = CarriableMember::NvmeHostId;
    let identity = Disposition::Locked {
        reason: LockReason::MachineIdentity { member: nvme },
    };

    // Row 3: an identity file on two hosts of three with different
    // values: locked, whatever its presence.
    let fleet = machine_state_fleet(
        HOSTNQN,
        nvme,
        &[
            ("a", Some(("nqn.a\n", false))),
            ("b", Some(("nqn.b\n", false))),
            ("c", None),
        ],
    );
    let rows = rows_at(&fleet, HOSTNQN);
    assert_eq!(rows.len(), 2, "row 3: {rows:#?}");
    for row in &rows {
        assert_eq!(row.disposition, identity, "row 3");
        let p = row.aggregate.as_ref().unwrap();
        assert_eq!((p.aggregate_count, p.total), (Some(2), 3), "row 3: 2/3");
    }

    // Row 4: every host's refined tarball included its own differing
    // value: locked, the edits counted and changing nothing.
    let fleet = machine_state_fleet(
        HOSTNQN,
        nvme,
        &[
            ("a", Some(("nqn.a\n", true))),
            ("b", Some(("nqn.b\n", true))),
            ("c", Some(("nqn.c\n", true))),
        ],
    );
    let rows = rows_at(&fleet, HOSTNQN);
    assert_eq!(rows.len(), 3, "row 4");
    for row in &rows {
        assert_eq!(row.disposition, identity, "row 4");
        let p = row.aggregate.as_ref().unwrap();
        assert_eq!((p.included_on, p.edited_on), (3, 3), "row 4: the edits");
    }

    // Row 5: a configuration member whose three hosts hold three
    // contents, which also meets the per-host rule: `machine_state_varies`
    // at `warn`, with the winner advisories, not `per_host_content`.
    let syspurpose = CarriableMember::Syspurpose;
    let fleet = machine_state_fleet(
        SYSPURPOSE,
        syspurpose,
        &[
            ("a", Some(("{\"role\":\"a\"}\n", false))),
            ("b", Some(("{\"role\":\"b\"}\n", false))),
            ("c", Some(("{\"role\":\"c\"}\n", false))),
        ],
    );
    let varies = excluded_with(DefaultReason::MachineStateVaries { member: syspurpose });
    let rows = rows_at(&fleet, SYSPURPOSE);
    assert_eq!(rows.len(), 3, "row 5");
    for row in &rows {
        assert_eq!(row.disposition, varies, "row 5");
        assert_eq!(row.disposition.level(true), OverrideLevel::Warn, "row 5");
    }
    let item = ItemKey {
        kind: RowKind::ConfigFile,
        key: SYSPURPOSE.into(),
    };
    let advisories = inspectah_core::aggregate::advisories::item_advisories(&fleet, &item);
    assert!(
        matches!(
            advisories.as_slice(),
            [
                CarryAdvisory::TiedWinner { .. },
                CarryAdvisory::MinorityWinner {
                    winner_hosts: 1,
                    total: 3
                },
            ]
        ),
        "row 5: {advisories:?}"
    );
}

/// § 6.9's table, through serialized host snapshots: the same content on
/// every host that has it is `machine_state`, even where every host
/// included its copy (decision 44); differing content is a lock on a
/// member that names the machine, and `machine_state_varies` on a
/// configuration member.
#[test]
fn fleet_machine_state_table() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_core::types::aggregate::VariantSelection;
    use inspectah_core::types::machine_state::CarriableMember;
    let nvme = CarriableMember::NvmeHostId;
    let syspurpose = CarriableMember::Syspurpose;

    for (member, path) in [(nvme, HOSTNQN), (syspurpose, SYSPURPOSE)] {
        for included in [false, true] {
            let label = format!("{member:?}, same content, included {included}");
            let fleet = machine_state_fleet(
                path,
                member,
                &[
                    ("a", Some(("same\n", included))),
                    ("b", Some(("same\n", included))),
                    ("c", None),
                ],
            );
            let rows = rows_at(&fleet, path);
            assert_eq!(rows.len(), 1, "{label}");
            assert_eq!(
                rows[0].disposition,
                excluded_with(DefaultReason::MachineState { member }),
                "{label}"
            );
            assert_eq!(rows[0].variant_selection, VariantSelection::Only, "{label}");
            let p = rows[0].aggregate.as_ref().unwrap();
            assert_eq!((p.count, p.total), (2, 3), "{label}: offered at 2/3");
            assert_eq!(p.included_on, if included { 2 } else { 0 }, "{label}");
        }
    }

    let differ = |member, path| {
        machine_state_fleet(
            path,
            member,
            &[
                ("a", Some(("one\n", false))),
                ("b", Some(("one\n", false))),
                ("c", Some(("two\n", false))),
            ],
        )
    };
    let fleet = differ(nvme, HOSTNQN);
    let rows = rows_at(&fleet, HOSTNQN);
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(
            row.disposition,
            Disposition::Locked {
                reason: LockReason::MachineIdentity { member: nvme }
            }
        );
    }
    let fleet = differ(syspurpose, SYSPURPOSE);
    let rows = rows_at(&fleet, SYSPURPOSE);
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(
            row.disposition,
            excluded_with(DefaultReason::MachineStateVaries { member: syspurpose })
        );
    }
    let selected: Vec<&str> = rows
        .iter()
        .filter(|r| r.variant_selection == VariantSelection::Selected)
        .map(|r| r.content.as_str())
        .collect();
    assert_eq!(
        selected,
        ["one\n"],
        "the most prevalent variant is selected"
    );
}

/// § 9.1's lock check, the path-wide and identity checks: the decided
/// fleet passes; a path locked at some variants and not at others, a
/// machine-identity path whose differing variants are not locked, and an
/// identity lock no rule gives (one variant, a configuration member, a
/// single host) are each refused.
#[test]
fn check_locks_path_wide_and_identity() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_core::types::machine_state::CarriableMember;
    use inspectah_pipeline::defaults::{LockViolation, LockedRow, check_locks};
    let nvme = CarriableMember::NvmeHostId;
    let differing = machine_state_fleet(
        HOSTNQN,
        nvme,
        &[
            ("a", Some(("nqn.a\n", false))),
            ("b", Some(("nqn.b\n", false))),
        ],
    );
    assert_eq!(check_locks(&differing), Ok(()));

    let varies = excluded_with(DefaultReason::MachineStateVaries { member: nvme });
    let with_rows = |dispositions: &[Disposition]| {
        let mut snap = differing.clone();
        for (row, d) in snap
            .config
            .as_mut()
            .unwrap()
            .files
            .iter_mut()
            .zip(dispositions)
        {
            row.disposition = d.clone();
        }
        snap
    };
    let lock = Disposition::Locked {
        reason: LockReason::MachineIdentity { member: nvme },
    };
    assert_eq!(
        check_locks(&with_rows(&[lock.clone(), varies.clone()])),
        Err(LockViolation::MixedLockAtPath {
            path: HOSTNQN.into()
        })
    );
    assert_eq!(
        check_locks(&with_rows(&[varies.clone(), varies.clone()])),
        Err(LockViolation::IdentityVariantsUnlocked {
            path: HOSTNQN.into()
        })
    );

    // One variant: no rule locks it.
    let same = machine_state_fleet(
        HOSTNQN,
        nvme,
        &[
            ("a", Some(("nqn.a\n", false))),
            ("b", Some(("nqn.a\n", false))),
        ],
    );
    assert_eq!(check_locks(&same), Ok(()));

    // An operator's edit adds a row the merge did not write: it is not a
    // host variant, so shared hosts stay one identity, and hosts that
    // differ are still refused unlocked.
    let with_edit = |snap: &InspectionSnapshot, disposition: Disposition| {
        let mut snap = snap.clone();
        let files = &mut snap.config.as_mut().unwrap().files;
        let mut edit = files[0].clone();
        edit.content = "nqn.edited\n".into();
        edit.aggregate = None;
        edit.disposition = disposition;
        files.push(edit);
        snap
    };
    let mut included_same = same.clone();
    included_same.config.as_mut().unwrap().files[0].disposition = Disposition::included();
    assert_eq!(
        check_locks(&with_edit(&included_same, Disposition::included())),
        Ok(())
    );
    assert_eq!(
        check_locks(&with_edit(
            &with_rows(&[varies.clone(), varies.clone()]),
            varies.clone()
        )),
        Err(LockViolation::IdentityVariantsUnlocked {
            path: HOSTNQN.into()
        })
    );

    let mut locked_same = same.clone();
    locked_same.config.as_mut().unwrap().files[0].disposition = lock.clone();
    let refused = Err(LockViolation::LockedWithoutRule {
        item: LockedRow::Config {
            path: HOSTNQN.into(),
        },
    });
    assert_eq!(check_locks(&locked_same), refused);

    // A configuration member whose variants differ is not locked.
    let syspurpose = CarriableMember::Syspurpose;
    let mut config_lock = machine_state_fleet(
        SYSPURPOSE,
        syspurpose,
        &[("a", Some(("one\n", false))), ("b", Some(("two\n", false)))],
    );
    assert_eq!(check_locks(&config_lock), Ok(()));
    for row in &mut config_lock.config.as_mut().unwrap().files {
        row.disposition = Disposition::Locked {
            reason: LockReason::MachineIdentity { member: syspurpose },
        };
    }
    assert!(
        matches!(
            check_locks(&config_lock),
            Err(LockViolation::LockedWithoutRule { .. })
        ),
        "{:?}",
        check_locks(&config_lock)
    );

    // A single host has one variant: an identity lock there is refused.
    let mut single = host("a");
    single.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            disposition: lock,
            ..machine_state_row(HOSTNQN, nvme, "nqn.a\n", false)
        }],
        withheld: Vec::new(),
    });
    assert_eq!(check_locks(&single), refused);
}

/// § 8: entries under `/usr` from the unmanaged-file walk survive the
/// merge and the fleet pass, and a written fleet loads with them: one on
/// every host is included, one on one host is kept, excluded.
#[test]
fn usr_entries_survive_the_merge() {
    let section = |paths: &[&str]| {
        Some(UnmanagedFileSection {
            items: paths
                .iter()
                .map(|path| UnmanagedFile {
                    path: (*path).to_string(),
                    size: 10,
                    content_hash: format!("{:0>64}", path.len()),
                    disposition: Disposition::included(),
                    ..Default::default()
                })
                .collect(),
            total_count: paths.len(),
            ..Default::default()
        })
    };
    let merged = fleet_of(
        &["host-a", "host-b"],
        vec![
            section(&["/usr/local/bin/tool", "/usr/lib/vendor/agent"]),
            section(&["/usr/local/bin/tool"]),
        ],
        put_unmanaged,
    );
    let reloaded = InspectionSnapshot::load(&merged.to_validated_json().expect("writes"))
        .expect("the fleet loads");
    let items = reloaded
        .unmanaged_files
        .expect("the section survives")
        .items;
    let row = |path: &str| {
        items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} survives the merge"))
    };
    assert!(row("/usr/local/bin/tool").disposition.is_included());
    assert!(!row("/usr/lib/vendor/agent").disposition.is_included());
}

/// A host's package row whose source-repo lookup failed, at `version`,
/// excluded for review as the single-host defaults leave it.
fn lookup_failed_row(version: &str) -> PackageEntry {
    use inspectah_core::defaults::reasons::NeedsReviewCause;
    use inspectah_core::types::repo::RepoAttribution;
    PackageEntry {
        version: version.into(),
        repo_attribution: RepoAttribution::LookupFailed {
            cause: Default::default(),
        },
        ..package(
            "mystery-tool",
            Disposition::decided(
                false,
                Some(DefaultReason::NeedsReview {
                    cause: NeedsReviewCause::SourceRepoUnknown,
                }),
            ),
        )
    }
}

/// The package versions to run each case at: the payload hash breaks a
/// prevalence tie, and at versions 3 and 6 the failed payload's hash is
/// the lower one.
const LOOKUP_VERSIONS: [&str; 6] = ["1", "2", "3", "4", "5", "6"];

/// A failed lookup carries no information, so the record whose source
/// is known wins the merge whatever the payload hashes and host order,
/// and even when more hosts failed than knew; the known host's include
/// is the fleet's, and an included row installs by name.
#[test]
fn a_known_source_beats_a_failed_lookup() {
    for version in LOOKUP_VERSIONS {
        let failed = lookup_failed_row(version);
        let known = PackageEntry {
            version: version.into(),
            ..added("mystery-tool")
        };
        let fleets = [
            vec![("a", vec![failed.clone()]), ("b", vec![known.clone()])],
            vec![("a", vec![known.clone()]), ("b", vec![failed.clone()])],
            vec![
                ("a", vec![failed.clone()]),
                ("b", vec![known.clone()]),
                ("c", vec![failed.clone()]),
            ],
        ];
        for order in fleets {
            let fleet = packages_fleet(&order);
            let row = package_row(&fleet, "mystery-tool");
            let case = format!("version {version}, {} hosts", order.len());
            assert!(!row.repo_attribution.lookup_failed(), "{case}: {row:?}");
            assert_eq!(row.source_repo, "baseos", "{case}");
            assert_eq!(row.disposition, Disposition::included(), "{case}");

            let containerfile =
                inspectah_pipeline::render::containerfile::render_containerfile(&fleet, None, None);
            assert!(
                containerfile
                    .lines()
                    .any(|l| l.trim() == "mystery-tool \\" || l.trim() == "mystery-tool"),
                "{case}: {containerfile}"
            );
            assert!(!containerfile.contains("source repo unknown"), "{case}");
            assert!(!containerfile.contains("# Source repo unknown"), "{case}");
        }
    }
}

/// The merged default reason is the known hosts': a known host's own
/// exclusion stands alone, not joined with the failed host's
/// unknown-source reason into `not_included_on_every_host`.
#[test]
fn the_merged_reason_comes_from_the_known_hosts() {
    use inspectah_core::defaults::reasons::NeedsReviewCause;
    let downgrade = Disposition::decided(
        false,
        Some(DefaultReason::NeedsReview {
            cause: NeedsReviewCause::VersionDowngrade,
        }),
    );
    for version in LOOKUP_VERSIONS {
        let known = PackageEntry {
            version: version.into(),
            source_repo: "baseos".into(),
            ..package("mystery-tool", downgrade.clone())
        };
        let fleet = packages_fleet(&[("a", vec![lookup_failed_row(version)]), ("b", vec![known])]);
        assert_eq!(
            package_row(&fleet, "mystery-tool").disposition,
            downgrade,
            "version {version}"
        );
    }
}

/// An operator's edit on a host whose lookup failed is a decision, not a
/// missing fact: it still counts beside a known host, while that host's
/// untouched exclusion does not. The tallies say so.
#[test]
fn a_failed_hosts_edits_still_count_beside_a_known_host() {
    let known = || ("b", vec![added("mystery-tool")]);
    let tallies = |fleet: &InspectionSnapshot| {
        let prevalence = package_row(fleet, "mystery-tool")
            .aggregate
            .clone()
            .expect("a fleet row has prevalence");
        (
            prevalence.included_on,
            prevalence.edited_on,
            prevalence.no_decision,
            prevalence.reasons.len(),
        )
    };

    // Untouched: no decision from the failed host.
    let fleet = packages_fleet(&[("a", vec![lookup_failed_row("1")]), known()]);
    assert_eq!(
        package_row(&fleet, "mystery-tool").disposition,
        Disposition::included()
    );
    assert_eq!(tallies(&fleet), (1, 0, 1, 0));

    // An edited include counts as an include, by an edit.
    let mut included = lookup_failed_row("1");
    included.disposition = included.disposition.with_edit(true);
    let fleet = packages_fleet(&[("a", vec![included]), known()]);
    assert_eq!(
        package_row(&fleet, "mystery-tool").disposition,
        Disposition::included()
    );
    assert_eq!(tallies(&fleet), (2, 1, 0, 0));

    // An edited exclusion still vetoes the known host's include.
    let mut excluded = lookup_failed_row("1");
    excluded.disposition = excluded.disposition.with_edit(false);
    let fleet = packages_fleet(&[("a", vec![excluded]), known()]);
    assert_eq!(
        package_row(&fleet, "mystery-tool").disposition,
        Disposition::decided(false, Some(DefaultReason::NotIncludedOnEveryHost))
    );
    assert_eq!(tallies(&fleet), (1, 0, 0, 0));
}

/// When every host's lookup failed, the row stays unknown: excluded for
/// review with the unknown-source reason, and re-scan advice when
/// included.
#[test]
fn every_host_failing_its_lookup_stays_unknown() {
    use inspectah_core::defaults::reasons::NeedsReviewCause;
    let fleet = packages_fleet(&[
        ("a", vec![lookup_failed_row("1")]),
        ("b", vec![lookup_failed_row("1")]),
    ]);
    let row = package_row(&fleet, "mystery-tool");
    assert!(row.repo_attribution.lookup_failed(), "{row:?}");
    assert_eq!(
        row.disposition,
        Disposition::decided(
            false,
            Some(DefaultReason::NeedsReview {
                cause: NeedsReviewCause::SourceRepoUnknown,
            }),
        )
    );
}
