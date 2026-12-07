//! A fleet's `installed_with` rows name the carried unit owners that pull
//! a package in, as `decide_host` does on one host: the union over the
//! hosts, each host's owners read as its scan reads them.

use crate::unit_hosts::{UnitHost, scan_finished};
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_pipeline::defaults::{decide_fleet, merge_fleet};

/// A vendor service whose enable makes a link.
const SERVICE: &str = "[Service]\nExecStart=/usr/bin/true\n[Install]\nWantedBy=multi-user.target\n";

/// A host with a leaf and the package it pulls in, `firewalld` requiring
/// `firewalld-filesystem`, and an auto package nothing pulls in. With
/// `owner`, `firewalld.service` is enabled, so `firewalld` is a carried
/// unit owner; without it the unit is disabled. With `explicit_dep`, the
/// host installed `firewalld-filesystem` explicitly.
fn host(
    hostname: &str,
    &Host {
        owner,
        explicit_dep,
    }: &Host,
) -> InspectionSnapshot {
    let unit_state = if owner { "enabled" } else { "disabled" };
    let userinstalled: &[&str] = if explicit_dep {
        &["httpd", "firewalld-filesystem"]
    } else {
        &["httpd"]
    };
    let mut snap = scan_finished(
        UnitHost::new()
            .base_package("glibc")
            .preset("disable *")
            .enabled_repos(&["appstream", "baseos"])
            .package("httpd")
            .package("httpd-core")
            .userinstalled(userinstalled)
            .requires("httpd", &["httpd-core"])
            .package("firewalld")
            .package("firewalld-filesystem")
            .requires("firewalld", &["firewalld-filesystem"])
            .unit("firewalld.service", unit_state)
            .vendor_unit("firewalld.service", SERVICE, Some("firewalld"))
            .package("rhc"),
    );
    snap.meta.insert("hostname".into(), hostname.into());
    snap
}

/// The aggregate of `hosts`, as the aggregate command builds it.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let (facts, _) = merge_fleet(hosts, None, None).expect("the hosts merge");
    decide_fleet(facts)
}

fn package<'a>(snap: &'a InspectionSnapshot, name: &str) -> &'a Disposition {
    &snap
        .rpm
        .as_ref()
        .expect("an rpm section")
        .packages_added
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{name} is merged"))
        .disposition
}

fn installed_with(parents: &[&str]) -> Disposition {
    Disposition::decided(
        false,
        Some(DefaultReason::InstalledWith {
            parents: parents.iter().map(|p| (*p).to_string()).collect(),
        }),
    )
}

/// One host of a fleet: whether it owns `firewalld.service`, and whether
/// it installed `firewalld-filesystem` explicitly.
struct Host {
    owner: bool,
    explicit_dep: bool,
}

/// An auto `firewalld-filesystem`, with or without the owner.
fn auto(owner: bool) -> Host {
    Host {
        owner,
        explicit_dep: false,
    }
}

/// One fleet of two hosts.
struct Case {
    name: &'static str,
    hosts: [Host; 2],
}

/// The rows every case reads: the owner's dependency names the owner, and
/// a package no owner pulls in keeps its leaf parents, or none.
const ROWS: &[(&str, &[&str])] = &[
    ("firewalld-filesystem", &["firewalld.x86_64"]),
    ("httpd-core", &["httpd.x86_64"]),
    ("rhc", &[]),
];

#[test]
fn fleet_dependency_rows_name_the_carried_unit_owner() {
    let cases = [
        Case {
            name: "the owner on both hosts",
            hosts: [auto(true), auto(true)],
        },
        Case {
            name: "the owner on one host only",
            hosts: [auto(true), auto(false)],
        },
        Case {
            name: "the owner only where the dependency is explicit",
            hosts: [
                Host {
                    owner: true,
                    explicit_dep: true,
                },
                auto(false),
            ],
        },
    ];
    for case in &cases {
        let snap = fleet(vec![
            host("web1", &case.hosts[0]),
            host("web2", &case.hosts[1]),
        ]);
        for (name, parents) in ROWS {
            assert_eq!(
                package(&snap, name),
                &installed_with(parents),
                "{}: {name}",
                case.name
            );
        }
    }
}
