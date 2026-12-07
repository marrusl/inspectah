//! Refine's classified rows, pinned across the classifier's move to
//! pipeline.
//!
//! The classifier decides each row's triage tag in
//! `inspectah_pipeline::classify`; refine builds its `Refined*` display
//! rows from that result. The snapshot below was recorded while the
//! classifier still lived in refine, so any difference in a row's tag is a
//! change in behavior, not in where the code lives. A row's disposition
//! is the snapshot's own: the scan's `decide_host` writes it, and the
//! builder copies it, so these unscanned fixtures show each row as
//! collected (the anaconda and `@commandline` rows were re-recorded when
//! the builder stopped applying their tier's disposition).
//!
//! The fixtures reach every branch of the classifier: each package path
//! (baseline match, suppressed, user added, version upgrade and
//! downgrade, local install, no repo, unknown provenance, `@commandline`
//! with its files captured, and every anaconda tier), each config kind with
//! a sensitive path and an unresolved redaction hint, services with and
//! without an owning package, a drop-in, a quadlet, flatpaks with full and
//! incomplete provenance, and each tuned state.

use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::redaction::{RedactionHint, RedactionState};
use inspectah_core::types::rpm::{
    FileOwnershipEntry, PackageEntry, PackageState, RpmSection, VersionChange,
    VersionChangeDirection,
};
use inspectah_core::types::units::{
    CarriedUnit, PresetDefault, SystemdDropIn, UnitFragment, UnitSection, UnitState,
    UnitStateChange, UnitSubject,
};
use inspectah_refine::classify::{
    classify_configs, classify_containers, classify_packages, classify_services, classify_tuned,
};
use serde::Serialize;

const ARCH: &str = "x86_64";

fn pkg(name: &str, state: PackageState, source_repo: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        arch: ARCH.into(),
        state,
        source_repo: source_repo.into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

fn config(path: &str, kind: ConfigFileKind, category: ConfigCategory) -> ConfigFileEntry {
    ConfigFileEntry {
        path: path.into(),
        kind,
        category,
        disposition: Disposition::included(),
        ..Default::default()
    }
}

fn unit(name: &str, owner: Option<&str>, state: UnitState) -> UnitStateChange {
    let name: inspectah_core::types::units::UnitName =
        name.to_owned().try_into().expect("a valid unit name");
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package: owner.map(str::to_owned),
    };
    let carried =
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried");
    UnitStateChange::new(carried, state, Some(PresetDefault::Disable)).expect("a state change")
}

fn baseline(names: &[&str]) -> BaselineData {
    BaselineData {
        image_digest: "sha256:test".into(),
        packages: names
            .iter()
            .map(|n| {
                (
                    format!("{n}.{ARCH}"),
                    BaselinePackageEntry {
                        name: (*n).into(),
                        epoch: None,
                        version: "1.0".into(),
                        release: "1.el10".into(),
                        arch: ARCH.into(),
                    },
                )
            })
            .collect(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

/// Every package path, every config kind, the redaction hint, a service
/// with its owner, containers, and tuned active without its package.
fn full_fixture() -> InspectionSnapshot {
    let packages = vec![
        pkg("bash", PackageState::Added, "baseos"),
        pkg("suppressed", PackageState::Added, "baseos"),
        pkg("htop", PackageState::Added, "epel"),
        pkg("openssl", PackageState::Modified, "baseos"),
        pkg("glibc", PackageState::Modified, "baseos"),
        pkg("local-tool", PackageState::LocalInstall, ""),
        pkg("orphan-tool", PackageState::NoRepo, "gone"),
        pkg("blank-repo", PackageState::Added, ""),
        pkg("cmdline-conf", PackageState::Added, "@commandline"),
        pkg("cmdline-bin", PackageState::Added, "@commandline"),
        pkg("grub2-tools", PackageState::Added, "anaconda"),
        pkg("firewalld", PackageState::Added, "anaconda"),
        pkg("sudo", PackageState::Added, "anaconda"),
        pkg("lshw", PackageState::Added, "anaconda"),
        pkg("tmux", PackageState::Added, "anaconda"),
        pkg("chrony", PackageState::Added, "anaconda"),
    ];
    let configs = vec![
        config(
            "/etc/cmdline-conf/app.conf",
            ConfigFileKind::Unowned,
            ConfigCategory::Other,
        ),
        config(
            "/etc/firewalld/zones/custom.xml",
            ConfigFileKind::RpmOwnedModified,
            ConfigCategory::Other,
        ),
        config(
            "/etc/sudoers",
            ConfigFileKind::RpmOwnedModified,
            ConfigCategory::Other,
        ),
        config(
            "/etc/ssh/sshd_config",
            ConfigFileKind::RpmOwnedModified,
            ConfigCategory::Other,
        ),
        config(
            "/etc/ssh/ssh_config",
            ConfigFileKind::RpmOwnedDefault,
            ConfigCategory::Other,
        ),
        config(
            "/etc/motd",
            ConfigFileKind::BaselineMatch,
            ConfigCategory::Other,
        ),
        config(
            "/etc/old-app.conf",
            ConfigFileKind::Orphaned,
            ConfigCategory::Other,
        ),
        config(
            "/etc/httpd/conf/httpd.conf",
            ConfigFileKind::Unowned,
            ConfigCategory::Other,
        ),
    ];
    InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        baseline: Some(baseline(&["bash", "suppressed", "openssl", "glibc"])),
        rpm: Some(RpmSection {
            packages_added: packages,
            baseline_suppressed: Some(vec![format!("suppressed.{ARCH}")]),
            version_changes: vec![
                VersionChange {
                    name: "openssl".into(),
                    arch: ARCH.into(),
                    direction: VersionChangeDirection::Upgrade,
                    ..Default::default()
                },
                VersionChange {
                    name: "glibc".into(),
                    arch: ARCH.into(),
                    direction: VersionChangeDirection::Downgrade,
                    ..Default::default()
                },
            ],
            file_ownership: vec![
                FileOwnershipEntry {
                    package_name: "cmdline-conf".into(),
                    paths: vec!["/etc/cmdline-conf/app.conf".into()],
                },
                FileOwnershipEntry {
                    package_name: "cmdline-bin".into(),
                    paths: vec!["/usr/bin/cmdline-bin".into()],
                },
                FileOwnershipEntry {
                    package_name: "firewalld".into(),
                    paths: vec!["/etc/firewalld/zones/custom.xml".into()],
                },
                FileOwnershipEntry {
                    package_name: "sudo".into(),
                    paths: vec!["/etc/sudoers".into()],
                },
                FileOwnershipEntry {
                    package_name: "openssh-server".into(),
                    paths: vec!["/etc/ssh/sshd_config".into()],
                },
            ],
            ..Default::default()
        }),
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: configs,
        }),
        units: Some(UnitSection {
            state_changes: vec![unit(
                "firewalld.service",
                Some("firewalld"),
                UnitState::Enabled,
            )],
            drop_ins: vec![SystemdDropIn {
                unit: "sshd.service".into(),
                path: "/etc/systemd/system/sshd.service.d/override.conf".into(),
                content: "[Service]\nRestart=always\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        containers: Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/web.container".into(),
                name: "web.container".into(),
                image: "quay.io/example/web:latest".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            flatpak_apps: vec![
                FlatpakApp {
                    app_id: "org.example.Full".into(),
                    remote: "flathub".into(),
                    branch: "stable".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                FlatpakApp {
                    app_id: "org.example.Partial".into(),
                    remote: String::new(),
                    branch: "stable".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        kernel_boot: Some(KernelBootSection {
            tuned_active: "throughput-performance".into(),
            tuned_disposition: Disposition::included(),
            ..Default::default()
        }),
        redaction_state: Some(RedactionState::SensitiveRetained {
            redacted_by: "inspectah 0.8.0".into(),
            config_hash: "abc".into(),
            unresolved_count: 1,
            unresolved_hints: vec![RedactionHint {
                path: "/etc/httpd/conf/httpd.conf".into(),
                reason: "possible credential".into(),
                confidence: None,
            }],
        }),
        ..Default::default()
    }
}

/// No baseline, a service with no owner, which also degrades the anaconda
/// evidence, and tuned installed with a custom profile.
fn degraded_fixture() -> InspectionSnapshot {
    InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        rpm: Some(RpmSection {
            packages_added: vec![
                pkg("tuned", PackageState::Added, "baseos"),
                pkg("openssl", PackageState::Modified, "baseos"),
                pkg("lshw", PackageState::Added, "anaconda"),
                pkg("tmux", PackageState::Added, "anaconda"),
            ],
            file_ownership: vec![FileOwnershipEntry {
                package_name: "tuned".into(),
                paths: vec!["/usr/lib/tuned".into()],
            }],
            ..Default::default()
        }),
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![config(
                "/etc/tuned/site/tuned.conf",
                ConfigFileKind::Unowned,
                ConfigCategory::Tuned,
            )],
        }),
        units: Some(UnitSection {
            state_changes: vec![unit("mystery.service", None, UnitState::Enabled)],
            ..Default::default()
        }),
        kernel_boot: Some(KernelBootSection {
            tuned_active: "site".into(),
            tuned_disposition: Disposition::excluded(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Tuned on its default profile with the package installed.
fn default_tuned_fixture() -> InspectionSnapshot {
    InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        rpm: Some(RpmSection {
            packages_added: vec![pkg("tuned", PackageState::Added, "baseos")],
            ..Default::default()
        }),
        kernel_boot: Some(KernelBootSection {
            tuned_active: "virtual-guest".into(),
            tuned_disposition: Disposition::included(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Every `Refined*` list refine builds for one snapshot.
#[derive(Serialize)]
struct RefinedRows {
    packages: Vec<inspectah_refine::types::RefinedPackage>,
    configs: Vec<inspectah_refine::types::RefinedConfig>,
    services: Vec<inspectah_refine::types::RefinedServiceState>,
    drop_ins: Vec<inspectah_refine::types::RefinedDropIn>,
    quadlets: Vec<inspectah_refine::types::RefinedQuadlet>,
    flatpaks: Vec<inspectah_refine::types::RefinedFlatpak>,
    tuned: Vec<inspectah_refine::types::RefinedTunedSelection>,
}

fn rows(snap: &InspectionSnapshot) -> RefinedRows {
    let (services, drop_ins) = classify_services(snap);
    let (quadlets, flatpaks) = classify_containers(snap);
    RefinedRows {
        packages: classify_packages(snap),
        configs: classify_configs(snap),
        services,
        drop_ins,
        quadlets,
        flatpaks,
        tuned: classify_tuned(snap),
    }
}

#[test]
fn refined_rows_unchanged_by_classifier_move() {
    insta::assert_json_snapshot!("full", rows(&full_fixture()));
    insta::assert_json_snapshot!("degraded", rows(&degraded_fixture()));
    insta::assert_json_snapshot!("default_tuned", rows(&default_tuned_fixture()));
}
