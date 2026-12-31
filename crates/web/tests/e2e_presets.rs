//! The small hosts the Playwright presets under `ui/e2e/fixtures/` are
//! recorded from (`e2e_fixtures_test`): each scenario's snapshot, built so
//! the real router serves the rows the specs act on.

use std::collections::BTreeMap;

use inspectah_core::accounts::account_ref;
use inspectah_core::baseline::{
    BaselineData, BaselinePackageEntry, ResolutionStrategy, TargetImageIdentity,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    ClampReason, Mode, ModeClamp, Ownership, OwnershipSection, PathRecord,
};
use inspectah_core::types::rpm::{
    InstalledGroup, PackageEntry, PackageState, RepoFile, RpmSection, VersionChange,
    VersionChangeDirection,
};
use inspectah_core::types::units::{
    CarriedUnit, DefaultTarget, PresetDefault, TargetUnit, UnitFragment, UnitName, UnitSection,
    UnitState, UnitStateChange, UnitSubject,
};
use inspectah_core::types::users::UserGroupSection;
use serde_json::json;

/// The distro repos every preset package comes from.
pub const BASEOS: &str = "rhel-9-for-x86_64-baseos-rpms";
pub const APPSTREAM: &str = "rhel-9-for-x86_64-appstream-rpms";

fn package(name: &str, version: &str, release: &str, repo: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        epoch: "0".into(),
        version: version.into(),
        release: release.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: repo.into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

fn baseline_package(name: &str, version: &str, release: &str) -> (String, BaselinePackageEntry) {
    (
        name.into(),
        BaselinePackageEntry {
            name: name.into(),
            epoch: None,
            version: version.into(),
            release: release.into(),
            arch: "x86_64".into(),
        },
    )
}

fn unit(name: &str, fragment: UnitFragment, disposition: Disposition) -> UnitStateChange {
    let name: UnitName = name.to_owned().try_into().expect("a unit name");
    let unit = CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("a subject"))
        .expect("a carried unit");
    let mut change = UnitStateChange::new(unit, UnitState::Enabled, Some(PresetDefault::Disable))
        .expect("a state change");
    change.disposition = disposition;
    change
}

fn named(name: &str) -> UnitName {
    name.to_owned().try_into().expect("a unit name")
}

/// The release the presets' base image reports, as the scan reads its
/// `/etc/os-release`: RHEL 9.4, the minor the single host targets.
fn base_release() -> OsRelease {
    OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version: "9.4 (Plow)".into(),
        version_id: "9.4".into(),
        id: "rhel".into(),
        pretty_name: "Red Hat Enterprise Linux 9.4 (Plow)".into(),
        ..Default::default()
    }
}

/// The `single-host` preset: a RHEL 9.4 host with a base image to compare
/// against, four leaf packages (one a version change, one a local
/// install), three configuration files (two modified package files,
/// one with a recorded owner and a narrowed mode, and one excluded site
/// file), two enabled services (one excluded) and one
/// interactive user.
pub fn single_host() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), json!("test-host-01.example.com"));
    snap.os_release = Some(OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version: "9.4 (Plow)".into(),
        version_id: "9.4".into(),
        id: "rhel".into(),
        pretty_name: "Red Hat Enterprise Linux 9.4 (Plow)".into(),
        ..Default::default()
    });
    snap.target_image = TargetImageIdentity {
        image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.4".into(),
        strategy: ResolutionStrategy::OsRelease,
    };
    snap.baseline = BaselineData {
        image_digest: "sha256:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2"
            .into(),
        packages: BTreeMap::from([
            baseline_package("bash", "5.2.26", "3.el9"),
            baseline_package("openssl", "3.0.6", "1.el9"),
        ]),
        extracted_at: "2026-05-17T00:00:00Z".into(),
        release: base_release(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                state: PackageState::BaseImageOnly,
                ..package("bash", "5.2.26", "3.el9", BASEOS)
            },
            package("httpd", "2.4.57", "11.el9_4.1", APPSTREAM),
            PackageEntry {
                epoch: "1".into(),
                state: PackageState::Modified,
                ..package("openssl", "3.0.7", "28.el9_4", BASEOS)
            },
            PackageEntry {
                state: PackageState::LocalInstall,
                ..package("custom-agent", "1.0.0", "1.el9", "")
            },
        ],
        // Every added package is a leaf, so the view lists each of them.
        leaf_packages: Some(
            ["bash", "httpd", "openssl", "custom-agent", "mod_ssl"]
                .map(|name| format!("{name}.x86_64"))
                .to_vec(),
        ),
        version_changes: vec![VersionChange {
            name: "openssl".into(),
            arch: "x86_64".into(),
            host_version: "3.0.7".into(),
            base_version: "3.0.6".into(),
            host_epoch: "1".into(),
            base_epoch: "1".into(),
            direction: VersionChangeDirection::Upgrade,
        }],
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/sysconfig/network".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                category: ConfigCategory::Other,
                content: "NETWORKING=yes\nHOSTNAME=test-host-01.example.com\n".into(),
                rpm_va_flags: Some("S.5....T.".into()),
                package: Some("initscripts".into()),
                diff_against_rpm: Some(
                    "--- /etc/sysconfig/network.rpmorig\n+++ /etc/sysconfig/network\n\
                     @@ -1 +1,2 @@\n NETWORKING=yes\n+HOSTNAME=test-host-01.example.com\n"
                        .into(),
                ),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/chrony.conf".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                category: ConfigCategory::Other,
                content: "# Use internal NTP servers\nserver ntp1.example.com iburst\n\
                          server ntp2.example.com iburst\ndriftfile /var/lib/chrony/drift\n\
                          makestep 1.0 3\nrtcsync\n"
                    .into(),
                rpm_va_flags: Some("S.5....T.".into()),
                package: Some("chrony".into()),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/sysctl.d/99-custom.conf".into(),
                kind: ConfigFileKind::Unowned,
                category: ConfigCategory::Sysctl,
                content:
                    "# Custom sysctl overrides\nnet.core.somaxconn = 4096\nvm.swappiness = 10\n"
                        .into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            },
        ],
    });
    // /etc/chrony.conf was world-writable on the host: the scan recorded
    // its owner and narrowed its mode. /etc/sysconfig/network has no
    // record.
    snap.ownership = Some(OwnershipSection {
        paths: BTreeMap::from([(
            Destination::new("/etc/chrony.conf").expect("a destination"),
            PathRecord::File {
                host: Ownership::Recorded {
                    owner: account_ref(0, Some("root".into())),
                    group: account_ref(992, Some("chrony".into())),
                    mode: Mode::try_from("0666".to_string()).expect("a mode"),
                },
                clamp: Some(ModeClamp {
                    mode: Mode::try_from("0664".to_string()).expect("a mode"),
                    reason: ClampReason::WorldWritableUnderEtc,
                }),
            },
        )]),
        ..Default::default()
    });
    snap.units = Some(UnitSection {
        state_changes: vec![
            unit(
                "httpd.service",
                UnitFragment::Vendor {
                    file: named("httpd.service"),
                    owning_package: Some("httpd".into()),
                },
                Disposition::included(),
            ),
            unit(
                "custom-agent.service",
                UnitFragment::Local {
                    file: named("custom-agent.service"),
                },
                Disposition::excluded(),
            ),
        ],
        ..Default::default()
    });
    snap.users_groups = Some(UserGroupSection {
        users: vec![json!({
            "name": "testuser", "uid": 1000, "gid": 1000, "shell": "/bin/bash",
            "home": "/home/testuser", "classification": "interactive",
            "password_choice": "none", "has_sudo": true, "has_subuid": false,
            "ssh_key_count": 1,
            "classification_rationale": "Interactive shell /bin/bash with home directory",
            "supplementary_groups": ["wheel", "testuser"],
            "password_status": "password_set",
            "disposition": {"kind": "decided", "include": true, "edited": false}
        })],
        ..Default::default()
    });
    snap
}

/// The kernel command line of the `view-kernel-arguments` preset: the
/// bootloader's names, which have no row, the interleaved huge-page line,
/// a bare flag, a long `isolcpus` list and a value no spelling can write.
pub const KERNEL_ARGUMENTS_CMDLINE: &str = "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro quiet \
     hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt \
     isolcpus=managed_irq,domain,2-3,6-7,10-11,14-15,18-19,22-23,26-27,30-31,34-35,38-39,42-43,46-47,50-51,54-55,58-59,62-63 \
     opt=a\"b";

/// The `isolcpus` value the preset holds as typed in refine.
pub const KERNEL_ARGUMENTS_TYPED_ISOLCPUS: &str = "managed_irq,domain,1-3,5-7,9-11,13-15,17-19,21-23,25-27,29-31,33-35,37-39,41-43,45-47,49-51,53-55,57-59,61-63";

/// The `view-kernel-arguments` preset: the single host with operator
/// kernel arguments, `isolcpus` holding a typed value beside the host's,
/// as a refined export holds it.
pub fn kernel_arguments() -> InspectionSnapshot {
    use inspectah_core::types::kernelboot::{ArgumentSelection, KernelBootSection};
    let mut snap = single_host();
    let mut kernel: KernelBootSection = crate::kernel_rows_support::kernel_with_rows(
        "test-host-01.example.com",
        KERNEL_ARGUMENTS_CMDLINE,
    );
    let isolcpus = kernel
        .argument_tallies
        .iter_mut()
        .find(|t| t.name == "isolcpus")
        .expect("an isolcpus row");
    isolcpus.selected =
        ArgumentSelection::Typed(vec![Some(KERNEL_ARGUMENTS_TYPED_ISOLCPUS.to_owned())]);
    isolcpus.disposition = isolcpus.disposition.with_edit(true);
    snap.kernel_boot = Some(kernel);
    snap
}

/// The `view-with-groups` preset: the single host with a renderable
/// "Web Server" group whose members are httpd and mod_ssl, and two
/// optional members installed: `mod_security`, which the export installs
/// by name, and the local install `custom-agent`, which it does not. So
/// the group's optional count is 1: it counts the optional members the
/// export names, not every one the host has.
pub fn with_groups() -> InspectionSnapshot {
    let mut snap = single_host();
    let rpm = snap.rpm.as_mut().expect("rpm");
    rpm.packages_added
        .push(package("mod_ssl", "2.4.57", "11.el9_4.1", APPSTREAM));
    rpm.packages_added
        .push(package("mod_security", "2.9.6", "1.el9", APPSTREAM));
    rpm.leaf_packages
        .as_mut()
        .expect("the single host lists its leaves")
        .push("mod_security.x86_64".into());
    rpm.installed_groups = Some(vec![InstalledGroup {
        name: "Web Server".into(),
        members: vec!["httpd".into(), "mod_ssl".into()],
        optional_installed: vec!["mod_security".into(), "custom-agent".into()],
        membership: inspectah_core::types::rpm::GroupMembership::Verified { missing: vec![] },
    }]);
    snap
}

/// The repo-disagreement presets: a RHEL 9.4 host with a verified
/// third-party `vendor` repo with two packages, included at scan.
pub fn vendor_repo() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.os_release = Some(base_release());
    snap.baseline = BaselineData {
        image_digest: "sha256:test".into(),
        packages: BTreeMap::new(),
        extracted_at: "2026-05-17T00:00:00Z".into(),
        release: base_release(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    let member = |name: &str| package(name, "1.0", "1", "vendor");
    snap.rpm = Some(RpmSection {
        packages_added: vec![member("vendor-agent"), member("vendor-tools")],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

/// A host with EPEL as a scan decides it: `certbot`, `htop` and
/// `python3-certbot-nginx`, installed by name from `epel`, what they pull in
/// from there, and `nginx` from AppStream.
pub fn epel_host() -> InspectionSnapshot {
    const LEAVES: [&str; 3] = ["certbot", "htop", "python3-certbot-nginx"];
    const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9";
    let id = |name: &str| format!("{name}.x86_64");
    let mut snap = vendor_repo();
    let rpm = snap.rpm.as_mut().expect("rpm");
    rpm.packages_added = LEAVES
        .iter()
        .chain(&EPEL_DEPENDENCIES)
        .map(|name| package(name, "1.0", "1.el9", "epel"))
        .chain([package("nginx", "1.20.1", "16.el9_4", APPSTREAM)])
        .collect();
    rpm.leaf_packages = Some(LEAVES.iter().chain(&["nginx"]).map(|n| id(n)).collect());
    rpm.auto_packages = Some(EPEL_DEPENDENCIES.map(id).into());
    rpm.leaf_dep_tree = json!({
        "certbot.x86_64": EPEL_DEPENDENCIES.map(id),
        "htop.x86_64": [],
        "nginx.x86_64": [],
        "python3-certbot-nginx.x86_64": EPEL_DEPENDENCIES.map(id),
    });
    rpm.repo_files = vec![RepoFile {
        path: "/etc/yum.repos.d/epel.repo".into(),
        content: format!(
            "[epel]\nname=Extra Packages for Enterprise Linux 9\n\
             metalink=https://example.invalid/epel\nenabled=1\ngpgcheck=1\n\
             gpgkey=file://{KEY}\n"
        ),
        ..Default::default()
    }];
    rpm.gpg_keys = vec![RepoFile {
        path: KEY.into(),
        content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmQINBGE3\n\
                  -----END PGP PUBLIC KEY BLOCK-----\n"
            .into(),
        ..Default::default()
    }];
    crate::scanned(snap)
}

/// What [`epel_host`]'s packages from `epel` pull in from there.
pub const EPEL_DEPENDENCIES: [&str; 9] = [
    "python3-acme",
    "python3-certbot",
    "python3-configargparse",
    "python3-josepy",
    "python3-parsedatetime",
    "python3-pyOpenSSL",
    "python3-pyrfc3339",
    "python3-zope-component",
    "python3-zope-interface",
];

/// A stock RHEL host's units (run R4 in
/// `process-docs/skills/real-host-validation-runs.md`): the default target
/// `multi-user.target` and, on RHEL 9, `NetworkManager-wait-online.service`
/// enabled against a disable preset, carried. The host is the run's RHEL
/// 9.8 or 10.2, with the target a scan resolves for it and an empty base
/// of its release.
pub fn stock_units(rhel9: bool) -> InspectionSnapshot {
    use inspectah_core::test_support::{empty_base, rhel_release, target_for};
    let mut snap = InspectionSnapshot::new();
    let release = rhel_release(if rhel9 { "9.8" } else { "10.2" });
    snap.target_image = target_for(&release);
    snap.baseline = empty_base(release.clone());
    snap.os_release = Some(release);
    let target = named("multi-user.target");
    let state_changes = if rhel9 {
        vec![unit(
            "NetworkManager-wait-online.service",
            UnitFragment::Vendor {
                file: named("NetworkManager-wait-online.service"),
                owning_package: Some("NetworkManager".into()),
            },
            Disposition::included(),
        )]
    } else {
        Vec::new()
    };
    snap.units = Some(UnitSection {
        state_changes,
        default_target: Some(DefaultTarget {
            target: TargetUnit::try_from(
                UnitSubject::new(
                    target.clone(),
                    UnitFragment::Vendor {
                        file: target,
                        owning_package: Some("systemd".into()),
                    },
                )
                .expect("a subject"),
            )
            .expect("a target"),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        ..Default::default()
    });
    snap
}

/// The `aggregate-3` fleet's hosts, by name: each one's packages and its
/// `/etc/chrony.conf`. `bash` and `openssl` are on every host, `httpd`
/// and its unit on two, `vim-enhanced` on one; two hosts share one
/// chrony configuration and the third has its own.
const FLEET_HOSTS: [(&str, &[&str], &str); 3] = [
    (
        "host-01.example.com",
        &["bash", "openssl", "httpd", "vim-enhanced"],
        CHRONY_INTERNAL,
    ),
    (
        "host-02.example.com",
        &["bash", "openssl", "httpd"],
        CHRONY_INTERNAL,
    ),
    ("host-03.example.com", &["bash", "openssl"], CHRONY_POOL),
];

/// The chrony configuration two of the fleet's hosts share.
const CHRONY_INTERNAL: &str = "# Use internal NTP servers\nserver ntp1.example.com iburst\n\
                               server ntp2.example.com iburst\ndriftfile /var/lib/chrony/drift\n\
                               makestep 1.0 3\nrtcsync\n";
/// The chrony configuration of the fleet's third host.
const CHRONY_POOL: &str = "pool 2.rhel.pool.ntp.org iburst\ndriftfile /var/lib/chrony/drift\n\
                           makestep 1.0 3\nrtcsync\n";

/// A RHEL 9.4 fleet host named `name`, its hostname recorded as a scan
/// records it.
fn fleet_host(name: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta.insert("hostname".into(), json!(name));
    snap.os_release = Some(OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version: "9.4 (Plow)".into(),
        version_id: "9.4".into(),
        id: "rhel".into(),
        pretty_name: "Red Hat Enterprise Linux 9.4 (Plow)".into(),
        ..Default::default()
    });
    snap.target_image = TargetImageIdentity {
        image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.4".into(),
        strategy: ResolutionStrategy::OsRelease,
    };
    snap
}

/// The `aggregate-3` preset's hosts (`FLEET_HOSTS`), each package a leaf
/// on the hosts that have it, `httpd.service` enabled where `httpd` is.
pub fn aggregate_hosts() -> Vec<InspectionSnapshot> {
    FLEET_HOSTS
        .iter()
        .map(|(name, packages, chrony)| {
            let mut snap = fleet_host(name);
            let repo = |p: &str| {
                if p == "bash" || p == "openssl" {
                    BASEOS
                } else {
                    APPSTREAM
                }
            };
            snap.rpm = Some(RpmSection {
                packages_added: packages
                    .iter()
                    .map(|p| package(p, "1.0", "1.el9", repo(p)))
                    .collect(),
                leaf_packages: Some(packages.iter().map(|p| format!("{p}.x86_64")).collect()),
                auto_packages: Some(Vec::new()),
                ..Default::default()
            });
            let config = |path: &str, content: &str, owner: &str| ConfigFileEntry {
                path: path.into(),
                kind: ConfigFileKind::RpmOwnedModified,
                category: ConfigCategory::Other,
                content: content.into(),
                rpm_va_flags: Some("S.5....T.".into()),
                package: Some(owner.into()),
                disposition: Disposition::included(),
                ..Default::default()
            };
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    config("/etc/sysconfig/network", "NETWORKING=yes\n", "initscripts"),
                    config("/etc/chrony.conf", chrony, "chrony"),
                ],
            });
            if packages.contains(&"httpd") {
                snap.units = Some(UnitSection {
                    state_changes: vec![unit(
                        "httpd.service",
                        UnitFragment::Vendor {
                            file: named("httpd.service"),
                            owning_package: Some("httpd".into()),
                        },
                        Disposition::included(),
                    )],
                    ..Default::default()
                });
            }
            snap
        })
        .collect()
}

/// The not-carried fleet: two hosts with `bash`, and on `nc-a` only
/// `rhc`, an auto package nothing installed pulls in, which owns
/// `rhcd.service`, enabled there. The fleet excludes `rhc` as not on
/// every host, so it is not carried and owns a unit enabled on a source
/// host: the not-carried notice names it (spec § 10).
pub fn not_carried_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::types::rpm::FileOwnershipEntry;
    use inspectah_core::types::units::UnitInventoryEntry;
    ["nc-a.example.com", "nc-b.example.com"]
        .into_iter()
        .map(|name| {
            let mut snap = fleet_host(name);
            let with_rhc = name == "nc-a.example.com";
            let mut packages = vec![package("bash", "5.1.8", "9.el9", BASEOS)];
            let mut auto = Vec::new();
            let mut ownership = Vec::new();
            if with_rhc {
                packages.push(package("rhc", "0.2.4", "5.el9", BASEOS));
                auto.push("rhc.x86_64".to_string());
                ownership.push(FileOwnershipEntry {
                    package_name: "rhc".into(),
                    paths: vec!["/usr/lib/systemd/system/rhcd.service".into()],
                });
            }
            snap.rpm = Some(RpmSection {
                packages_added: packages,
                leaf_packages: Some(vec!["bash.x86_64".into()]),
                leaf_dep_tree: json!({}),
                auto_packages: Some(auto),
                file_ownership: ownership,
                ..Default::default()
            });
            if with_rhc {
                snap.units = Some(UnitSection {
                    inventory: vec![UnitInventoryEntry {
                        unit: named("rhcd.service"),
                        state: UnitState::Enabled,
                        preset: None,
                    }],
                    ..Default::default()
                });
            }
            snap
        })
        .collect()
}

/// The tmpfiles.d fragment every host of the tmpfiles owner fleet carries.
pub const TMPFILES_OWNER_FRAGMENT: &str = "/etc/tmpfiles.d/appone.conf";

/// The tmpfiles owner fleet: two hosts with the same
/// [`TMPFILES_OWNER_FRAGMENT`], whose one line names a user and a group
/// neither host knew, so the image has neither.
pub fn tmpfiles_owner_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::ownership::{GroupLookup, UserLookup};
    let account = |name: &str| AccountName::parse(name).expect("an account name");
    ["to-a.example.com", "to-b.example.com"]
        .into_iter()
        .map(|name| {
            let mut snap = fleet_host(name);
            snap.config = Some(ConfigSection {
                files: vec![ConfigFileEntry {
                    path: TMPFILES_OWNER_FRAGMENT.into(),
                    kind: ConfigFileKind::Unowned,
                    category: ConfigCategory::Tmpfiles,
                    content: "d /var/lib/appone/cache 0750 appuser appgroup 30d\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            snap.ownership = Some(OwnershipSection {
                users: BTreeMap::from([(account("appuser"), UserLookup::NotFound)]),
                groups: BTreeMap::from([(account("appgroup"), GroupLookup::NotFound)]),
                ..Default::default()
            });
            snap
        })
        .collect()
}

/// The repo the rpm-needed fleet's hosts keep disabled, which `openh264`
/// was installed from.
pub const DISABLED_REPO: &str = "epel-cisco-openh264";

/// The rpm-needed fleet: three hosts with `httpd` from a repo and three
/// packages the scan marked repo-less. `vendor-tool` and `vendor-agent`
/// were installed from local RPMs: one host's dnf cache held the first, so
/// the record most hosts share has no RPM, and two hosts' held the second.
/// `openh264` came from [`DISABLED_REPO`], whose `.repo` file is carried.
pub fn rpm_needed_hosts() -> Vec<InspectionSnapshot> {
    let repoless = |name: &str, repo: &str, cached: bool| {
        let outcome = if cached {
            "cached RPM bundled (pre-excluded, no GPG verification)"
        } else {
            "manual resolution needed"
        };
        PackageEntry {
            repoless_cached: cached,
            repoless_annotation: format!(
                "No repo source: repo '{repo}' not in enabled repos, {outcome}"
            ),
            ..package(name, "1.0", "1.el9", repo)
        }
    };
    let local = |name: &str, cached: bool| PackageEntry {
        state: PackageState::LocalInstall,
        ..repoless(name, "@commandline", cached)
    };
    [
        ("rn-a.example.com", true, true),
        ("rn-b.example.com", false, true),
        ("rn-c.example.com", false, false),
    ]
    .into_iter()
    .map(|(host, tool_cached, agent_cached)| {
        let mut snap = fleet_host(host);
        let packages = vec![
            package("httpd", "2.4.57", "11.el9_4", APPSTREAM),
            repoless("openh264", DISABLED_REPO, false),
            local("vendor-agent", agent_cached),
            local("vendor-tool", tool_cached),
        ];
        snap.rpm = Some(RpmSection {
            leaf_packages: Some(
                packages
                    .iter()
                    .map(|p| format!("{}.x86_64", p.name))
                    .collect(),
            ),
            auto_packages: Some(Vec::new()),
            packages_added: packages,
            repo_files: vec![RepoFile {
                path: format!("/etc/yum.repos.d/{DISABLED_REPO}.repo"),
                content: format!(
                    "[{DISABLED_REPO}]\nname=openh264\n\
                     baseurl=http://example.invalid/openh264\nenabled=0\n"
                ),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap
    })
    .collect()
}

/// The value forty hosts of the kernel arguments fleet write for
/// `memmap`: the argument repeated, over 120 characters.
pub const KERNEL_ARGUMENTS_FLEET_MEMMAP: &str = "memmap=64M!0x100000000 memmap=128M!0x200000000 \
     memmap=256M!0x300000000 memmap=512M!0x400000000 memmap=1G!0x500000000 \
     memmap=2G!0x600000000";

/// The one host's `memmap` value in the kernel arguments fleet.
pub const KERNEL_ARGUMENTS_FLEET_MEMMAP_ODD: &str = "memmap=64M!0x100000000";

/// The hosts of the kernel arguments fleet, `kf-01` to `kf-40` holding
/// the long `memmap` value and the last host the short one.
pub const KERNEL_ARGUMENTS_FLEET_HOSTS: usize = 41;

/// The kernel arguments fleet: every host writes `nosmt`; forty hosts
/// write `memmap` repeated as [`KERNEL_ARGUMENTS_FLEET_MEMMAP`], one
/// writes it once, so the `memmap` row offers two values and discloses
/// forty hosts behind one of them.
pub fn kernel_arguments_fleet_hosts() -> Vec<InspectionSnapshot> {
    (1..=KERNEL_ARGUMENTS_FLEET_HOSTS)
        .map(|i| {
            let name = format!("kf-{i:02}.example.com");
            let memmap = if i < KERNEL_ARGUMENTS_FLEET_HOSTS {
                KERNEL_ARGUMENTS_FLEET_MEMMAP
            } else {
                KERNEL_ARGUMENTS_FLEET_MEMMAP_ODD
            };
            let mut snap = fleet_host(&name);
            snap.kernel_boot = Some(crate::kernel_rows_support::kernel_with_rows(
                &name,
                &format!("nosmt {memmap}"),
            ));
            snap
        })
        .collect()
}

/// The `unit-states` fleet: three hosts with `chrony` installed and
/// `chronyd.service` enabled on `us-a`, disabled on `us-b` and masked on
/// `us-c`. A three-way tie, which the enabled host wins (spec § 6.4), so
/// the row keeps one host and names each other state with its own host.
pub fn unit_states_hosts() -> Vec<InspectionSnapshot> {
    [
        ("us-a.example.com", UnitState::Enabled),
        ("us-b.example.com", UnitState::Disabled),
        ("us-c.example.com", UnitState::Masked),
    ]
    .into_iter()
    .map(|(name, state)| {
        let mut snap = fleet_host(name);
        snap.rpm = Some(RpmSection {
            packages_added: vec![package("chrony", "4.5", "1.el9", BASEOS)],
            leaf_packages: Some(vec!["chrony.x86_64".into()]),
            auto_packages: Some(Vec::new()),
            ..Default::default()
        });
        let chronyd = unit(
            "chronyd.service",
            UnitFragment::Vendor {
                file: named("chronyd.service"),
                owning_package: Some("chrony".into()),
            },
            Disposition::included(),
        );
        let chronyd =
            UnitStateChange::new(chronyd.unit().clone(), state, Some(PresetDefault::Enable))
                .expect("a state change");
        snap.units = Some(UnitSection {
            state_changes: vec![chronyd],
            ..Default::default()
        });
        snap
    })
    .collect()
}

/// The aggregate repo-disagreement presets: three hosts with the verified
/// third-party `vendor` repo. With `on_every_host` both of its packages
/// are leaves on every host, so the fleet carries them; without, the
/// third host lacks them, so the fleet excludes them as not on every
/// host.
pub fn vendor_repo_hosts(on_every_host: bool) -> Vec<InspectionSnapshot> {
    FLEET_HOSTS
        .iter()
        .enumerate()
        .map(|(i, (name, _, _))| {
            let mut snap = vendor_repo();
            let host = fleet_host(name);
            snap.meta = host.meta;
            snap.os_release = host.os_release;
            snap.target_image = host.target_image;
            let rpm = snap.rpm.as_mut().expect("rpm");
            if !on_every_host && i == FLEET_HOSTS.len() - 1 {
                rpm.packages_added.clear();
            }
            rpm.leaf_packages = Some(
                rpm.packages_added
                    .iter()
                    .map(|p| format!("{}.x86_64", p.name))
                    .collect(),
            );
            rpm.auto_packages = Some(Vec::new());
            snap
        })
        .collect()
}

/// Two leaves of the `vendor` repo on every host, whose third host has no
/// `vendor.repo`: the fleet carries the packages and leaves out the file.
pub fn vendor_repo_file_missing_hosts() -> Vec<InspectionSnapshot> {
    let mut hosts = vendor_repo_hosts(true);
    let last = hosts.last_mut().expect("a host");
    last.rpm.as_mut().expect("rpm").repo_files.clear();
    hosts
}

/// The digest the fleet's unmanaged files ship, the same on every host.
const SERVER_DIGEST: &str = "5f0c3c1a9b7e2d4f6a8c0e1b3d5f7a9c2e4b6d8f0a1c3e5b7d9f1a3c5e7b9d0f";
const VAR_DIGEST: &str = "8e2a4c6e8a0c2e4a6c8e0a2c4e6a8c0e2a4c6e8a0c2e4a6c8e0a2c4e6a8c0e2a";

/// The aggregate software preset's hosts: the three fleet hosts, each with
/// a pip virtual environment that has a `requirements.txt`, an npm
/// project with no manifest, and two unmanaged files, an ELF binary under
/// `/opt` and a data file the scan marked as under `/var`, owned by uid
/// and gid 1000.
pub fn software_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::types::nonrpm::{
        FileType, LanguagePackage, NonRpmItem, NonRpmSoftwareSection, ProvenanceSignals,
        UnmanagedFile, UnmanagedFileSection,
    };
    let pip = |name: &str, version: &str| LanguagePackage {
        name: name.into(),
        version: version.into(),
        pinned: false,
    };
    let file =
        |path: &str, file_type: FileType, size: u64, under_var: bool, digest: &str| UnmanagedFile {
            path: path.into(),
            size,
            file_type: file_type.clone(),
            provenance: ProvenanceSignals {
                file_type,
                last_modified: 1_700_000_000,
                mutable: under_var,
                writable_mount: true,
                service_working_dir: !under_var,
            },
            disposition: Disposition::included(),
            under_var,
            content_hash: digest.into(),
            ..Default::default()
        };
    let record = |path: &str| {
        (
            Destination::new(path).expect("a destination"),
            PathRecord::File {
                host: Ownership::Recorded {
                    owner: account_ref(1000, Some("app".into())),
                    group: account_ref(1000, Some("app".into())),
                    mode: Mode::try_from("0755".to_string()).expect("a mode"),
                },
                clamp: None,
            },
        )
    };
    const SERVER: &str = "/opt/app/server";
    const DATA: &str = "/opt/splunk/var/data.db";
    FLEET_HOSTS
        .iter()
        .map(|(name, _, _)| {
            let mut snap = fleet_host(name);
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                items: vec![
                    NonRpmItem {
                        path: "/opt/app/venv".into(),
                        name: "venv".into(),
                        method: "python venv".into(),
                        confidence: "high".into(),
                        disposition: Disposition::included(),
                        packages: vec![pip("flask", "2.3.3"), pip("requests", "2.31.0")],
                        manifest_files: BTreeMap::from([(
                            "requirements.txt".into(),
                            "flask==2.3.3\nrequests==2.31.0\n".into(),
                        )]),
                        ..Default::default()
                    },
                    NonRpmItem {
                        path: "/opt/web".into(),
                        name: "web".into(),
                        method: "npm lockfile".into(),
                        confidence: "medium".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            });
            snap.unmanaged_files = Some(UnmanagedFileSection {
                items: vec![
                    file(SERVER, FileType::ElfBinary, 1_048_576, false, SERVER_DIGEST),
                    file(DATA, FileType::DataFile, 52_000_000, true, VAR_DIGEST),
                ],
                total_size: 1_048_576 + 52_000_000,
                total_count: 2,
                ..Default::default()
            });
            snap.ownership = Some(OwnershipSection {
                paths: BTreeMap::from([record(SERVER), record(DATA)]),
                ..Default::default()
            });
            snap
        })
        .collect()
}

/// How many hosts the fleet-rows preset merges.
const FLEET_ROWS_HOSTS: usize = 20;
/// The fleet-rows hosts where `jq` is a leaf; on the rest `ansible-core`
/// pulled it in.
const JQ_LEAF_HOSTS: usize = 15;
/// Of the hosts where `jq` is a leaf, how many hold it by an operator's
/// include, as a refined tarball does.
const JQ_EDITED_HOSTS: usize = 3;
/// The fleet-rows hosts that install `tmux` from AppStream; the rest
/// install it from EPEL.
const TMUX_APPSTREAM_HOSTS: usize = 18;
/// The fleet-rows hosts whose compose file runs the first image version;
/// the rest run the second.
const COMPOSE_FIRST_HOSTS: usize = 12;

/// The fleet-rows preset's hosts: twenty fleet hosts, each with `jq`.
/// On fifteen it is a leaf, three of those included by an edit; on the
/// other five `ansible-core` pulled it in. Every host holds a drop-in for
/// `httpd.service` that the units section materializes, which the scan's
/// shadow pass marks; `localtool`, a leaf no enabled repo provides;
/// `tmux`, from AppStream on eighteen hosts and EPEL on two; and
/// `/srv/app/compose.yaml`, running `app:1.0` on twelve hosts and
/// `app:2.0` on eight.
pub fn fleet_rows_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::types::config::{ConfigShadow, shadow_matching_config_entries};
    use inspectah_core::types::containers::{ComposeFile, ComposeService, ContainerSection};
    const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/override.conf";
    const COMPOSE: &str = "/srv/app/compose.yaml";
    (1..=FLEET_ROWS_HOSTS)
        .map(|i| {
            let mut snap = fleet_host(&format!("fleet-{i:02}.example.com"));
            let leaf = i <= JQ_LEAF_HOSTS;
            let edited = leaf && i > JQ_LEAF_HOSTS - JQ_EDITED_HOSTS;
            let mut jq = package("jq", "1.6", "17.el9", APPSTREAM);
            if edited {
                jq.disposition = Disposition::included().with_edit(true);
            }
            let localtool = PackageEntry {
                repoless_annotation: "no enabled repo provides it".into(),
                ..package("localtool", "2.0", "1", "")
            };
            let tmux_repo = if i <= TMUX_APPSTREAM_HOSTS {
                APPSTREAM
            } else {
                "epel"
            };
            let mut packages = vec![jq, localtool, package("tmux", "3.2a", "5.el9", tmux_repo)];
            let mut leaves = vec!["localtool.x86_64".to_string(), "tmux.x86_64".to_string()];
            let mut tree = json!({});
            if leaf {
                leaves.push("jq.x86_64".into());
            } else {
                packages.push(package("ansible-core", "2.14.17", "1.el9", APPSTREAM));
                leaves.push("ansible-core.x86_64".into());
                tree = json!({"ansible-core.x86_64": ["jq.x86_64"]});
            }
            snap.rpm = Some(RpmSection {
                packages_added: packages,
                leaf_packages: Some(leaves),
                leaf_dep_tree: tree,
                auto_packages: Some(Vec::new()),
                ..Default::default()
            });
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: DROP_IN.into(),
                    kind: ConfigFileKind::Unowned,
                    category: ConfigCategory::Other,
                    content: "[Service]\nNice=5\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            });
            let owners = std::collections::BTreeSet::from([
                Destination::new(DROP_IN).expect("a destination")
            ]);
            shadow_matching_config_entries(snap.config.as_mut(), &owners, ConfigShadow::Units);
            let image = if i <= COMPOSE_FIRST_HOSTS {
                "app:1.0"
            } else {
                "app:2.0"
            };
            snap.containers = Some(ContainerSection {
                compose_files: vec![ComposeFile {
                    path: COMPOSE.into(),
                    images: vec![ComposeService {
                        service: "web".into(),
                        image: format!("registry.example.com/{image}"),
                    }],
                    disposition: Disposition::included(),
                    raw_content: Some(format!(
                        "services:\n  web:\n    image: registry.example.com/{image}\n"
                    )),
                    ..Default::default()
                }],
                ..Default::default()
            });
            snap
        })
        .collect()
}

/// The banner preset's two hosts, and the content of the one file they
/// hold differently, by host.
const BANNER_HOSTS: [(&str, &str); 2] = [
    ("ban-a.example.com", "tier=gold\n"),
    ("ban-b.example.com", "tier=silver\n"),
];

/// The banner preset's hosts: two, so the aggregate's sections are flat.
/// Both hold `bash`, the same `/etc/app/a.conf`, and a drop-in for
/// `httpd.service` that the units section materializes; `/etc/app/z.conf`
/// and the drop-in differ between them. So Configuration Files lists
/// `a.conf` ahead of `z.conf`, the one actionable variant item, and the
/// drop-in is a row with versions and no picker, another section deciding
/// it.
pub fn banner_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::types::config::{ConfigShadow, shadow_matching_config_entries};
    const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/override.conf";
    BANNER_HOSTS
        .iter()
        .enumerate()
        .map(|(i, (name, tier))| {
            let mut snap = fleet_host(name);
            snap.rpm = Some(RpmSection {
                packages_added: vec![package("bash", "5.1.8", "9.el9", BASEOS)],
                leaf_packages: Some(vec!["bash.x86_64".into()]),
                auto_packages: Some(Vec::new()),
                ..Default::default()
            });
            let config = |path: &str, kind: ConfigFileKind, content: String| ConfigFileEntry {
                path: path.into(),
                kind,
                category: ConfigCategory::Other,
                content,
                disposition: Disposition::included(),
                ..Default::default()
            };
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    config(
                        "/etc/app/a.conf",
                        ConfigFileKind::Unowned,
                        "mode=on\n".into(),
                    ),
                    config("/etc/app/z.conf", ConfigFileKind::Unowned, (*tier).into()),
                    config(
                        DROP_IN,
                        ConfigFileKind::Unowned,
                        format!("[Service]\nNice={}\n", i + 5),
                    ),
                ],
            });
            let owners = std::collections::BTreeSet::from([
                Destination::new(DROP_IN).expect("a destination")
            ]);
            shadow_matching_config_entries(snap.config.as_mut(), &owners, ConfigShadow::Units);
            snap
        })
        .collect()
}

/// The variant-kinds preset's hosts, by name.
const VARIANT_HOSTS: [&str; 4] = [
    "var-a.example.com",
    "var-b.example.com",
    "var-c.example.com",
    "var-d.example.com",
];
/// The variant-kinds host that differs from the other three.
const ODD_HOST: usize = 3;
/// The digests of the variant-kinds preset's unmanaged files: the tool the
/// first two hosts ship, the one the third ships, and the helper three
/// hosts ship.
const TOOL_DIGEST_AB: &str = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809";
const TOOL_DIGEST_C: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0";
const HELPER_DIGEST: &str = "0c1d2e3f405162738495a6b7c8d9e0f10c1d2e3f405162738495a6b7c8d9e0f1";

/// A vendor target unit named `name`.
fn target_unit(name: &str) -> TargetUnit {
    TargetUnit::try_from(
        UnitSubject::new(
            named(name),
            UnitFragment::Vendor {
                file: named(name),
                owning_package: Some("systemd".into()),
            },
        )
        .expect("a subject"),
    )
    .expect("a target")
}

/// The variant-kinds preset's hosts (convergence spec § 9.2's kind table):
/// four hosts that agree on three and differ on the fourth, `var-d`, in
/// each kind that has variants or a payload. `vendor.repo` points at
/// another mirror there; `/opt/tool/bin` ships one build on `var-a` and
/// `var-b`, another on `var-c`, and is a symlink on `var-d`;
/// `/opt/tool/helper` is a symlink on `var-a` and one build elsewhere;
/// `/opt/tool/current` is a symlink everywhere, to another release on
/// `var-d`;
/// the `/opt/app/venv` environment pins another `flask` on `var-d`, and
/// every host has a binary named `tool` under `/opt/a` and `/opt/b`;
/// `chronyd.service` is disabled on `var-d`; the tuned profile, the
/// default target, the `/srv/www` file context, the SELinux label of
/// `tcp/8080`, `hugepages` and `syspurpose.json` each hold another value
/// there; `/etc/app/tier.conf` and the label of `tcp/8443` have three;
/// `/etc/app/db.conf` is alike on every host once its password is redacted;
/// every host sets the `/srv/home` equivalence alike, and every host but
/// `var-a` holds one file-context line the parser could not place.
pub fn variant_kinds_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::kernelboot::KernelBootSection;
    use inspectah_core::types::machine_state::CarriableMember;
    use inspectah_core::types::nonrpm::{
        FileType, LanguagePackage, NonRpmItem, NonRpmSoftwareSection, ProvenanceSignals,
        UnmanagedFile, UnmanagedFileSection,
    };
    use inspectah_core::types::redaction::{
        Confidence, DetectionMethod, FindingKind, RedactionFinding, RedactionKind,
    };
    use inspectah_core::types::selinux::{
        FcontextFileType, FcontextRule, SelinuxContext, SelinuxPortLabel, SelinuxSection,
    };
    let pip = |name: &str, version: &str| LanguagePackage {
        name: name.into(),
        version: version.into(),
        pinned: true,
    };
    let unmanaged = |path: &str, digest: Option<&str>, target: &str| {
        let file_type = if digest.is_some() {
            FileType::ElfBinary
        } else {
            FileType::Symlink
        };
        UnmanagedFile {
            path: path.into(),
            size: 4096,
            file_type: file_type.clone(),
            provenance: ProvenanceSignals {
                file_type,
                last_modified: 1_700_000_000,
                ..Default::default()
            },
            disposition: Disposition::included(),
            content_hash: digest.unwrap_or_default().into(),
            link_target: if digest.is_some() {
                String::new()
            } else {
                target.into()
            },
            ..Default::default()
        }
    };
    VARIANT_HOSTS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let odd = i == ODD_HOST;
            let mut snap = fleet_host(name);
            let mirror = if odd { "mirror2" } else { "mirror1" };
            let repo_file = |name: &str, content: String| RepoFile {
                path: format!("/etc/yum.repos.d/{name}.repo"),
                content,
                disposition: Disposition::included(),
                ..Default::default()
            };
            snap.rpm = Some(RpmSection {
                repo_files: vec![
                    repo_file(
                        "vendor",
                        format!(
                            "[vendor]\nname=Vendor\nbaseurl=http://{mirror}.example.invalid/vendor\n"
                        ),
                    ),
                    repo_file(
                        "extra",
                        format!(
                            "[extra]\nname=Extra\nbaseurl=http://{mirror}.example.invalid/extra\n"
                        ),
                    ),
                    // The distro's default repo file, which the base
                    // image supplies: no repo switch owns it.
                    RepoFile {
                        is_default_repo: true,
                        disposition: Disposition::excluded(),
                        ..repo_file(
                            "redhat",
                            format!(
                                "[{BASEOS}]\nname=BaseOS\nbaseurl=http://{mirror}.example.invalid/baseos\n"
                            ),
                        )
                    },
                    repo_file(
                        "archive",
                        format!(
                            "[archive]\nname=Archive\nenabled=0\nbaseurl=http://{mirror}.example.invalid/archive\n"
                        ),
                    ),
                ],
                ..Default::default()
            });
            let tool = match i {
                0 | 1 => Some(TOOL_DIGEST_AB),
                2 => Some(TOOL_DIGEST_C),
                _ => None,
            };
            let helper = (i != 0).then_some(HELPER_DIGEST);
            let flask = if odd { "3.0.0" } else { "2.3.3" };
            // Two Go binaries both named `tool`, at two paths: two items.
            let binary = |path: &str| NonRpmItem {
                path: path.into(),
                name: "tool".into(),
                method: "ELF binary".into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                ..Default::default()
            };
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                items: vec![binary("/opt/a/tool"), binary("/opt/b/tool"), NonRpmItem {
                    path: "/opt/app/venv".into(),
                    name: "venv".into(),
                    method: "python venv".into(),
                    confidence: "high".into(),
                    disposition: Disposition::included(),
                    packages: vec![pip("flask", flask), pip("requests", "2.31.0")],
                    manifest_files: BTreeMap::from([(
                        "requirements.txt".into(),
                        format!("flask=={flask}\nrequests==2.31.0\n"),
                    )]),
                    ..Default::default()
                }],
                ..Default::default()
            });
            snap.unmanaged_files = Some(UnmanagedFileSection {
                items: vec![
                    unmanaged("/opt/tool/bin", tool, "/usr/local/bin/tool"),
                    unmanaged("/opt/tool/helper", helper, "/usr/local/bin/tool"),
                    unmanaged(
                        "/opt/tool/current",
                        None,
                        if odd {
                            "/opt/tool/releases/2"
                        } else {
                            "/opt/tool/releases/1"
                        },
                    ),
                ],
                total_count: 3,
                ..Default::default()
            });
            let mut chronyd = unit(
                "chronyd.service",
                UnitFragment::Vendor {
                    file: named("chronyd.service"),
                    owning_package: Some("chrony".into()),
                },
                Disposition::included(),
            );
            if odd {
                chronyd = UnitStateChange::new(
                    chronyd.unit().clone(),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .expect("a state change");
            }
            snap.units = Some(UnitSection {
                state_changes: vec![chronyd],
                default_target: Some(DefaultTarget {
                    target: target_unit(if odd {
                        "graphical.target"
                    } else {
                        "multi-user.target"
                    }),
                    disposition: Disposition::included(),
                    aggregate: None,
                    values: None,
                }),
                ..Default::default()
            });
            let cmdline = format!("ro quiet hugepages={}", if odd { "2048" } else { "1024" });
            snap.kernel_boot = Some(KernelBootSection {
                tuned_active: if odd {
                    "virtual-guest"
                } else {
                    "throughput-performance"
                }
                .into(),
                tuned_disposition: Disposition::included(),
                ..crate::kernel_rows_support::kernel_with_rows(name, &cmdline)
            });
            snap.selinux = Some(SelinuxSection {
                fcontext_rules: vec![FcontextRule::Label {
                    spec: "/srv/www(/.*)?".into(),
                    file_type: FcontextFileType::All,
                    context: SelinuxContext {
                        user: "system_u".into(),
                        role: "object_r".into(),
                        type_: if odd {
                            "httpd_sys_rw_content_t"
                        } else {
                            "httpd_sys_content_t"
                        }
                        .into(),
                        level: Some("s0".into()),
                    },
                    disposition: Disposition::included(),
                    aggregate: None,
                    values: None,
                }]
                .into_iter()
                // One equivalence every host sets alike, and a line the
                // parser could not place on every host but `var-a`.
                .chain([FcontextRule::Equivalence {
                    subject: "/srv/home".into(),
                    labeled_like: "/home".into(),
                    disposition: Disposition::included(),
                    aggregate: None,
                    values: None,
                }])
                .chain((i != 0).then(|| FcontextRule::Unparsed {
                    raw: "/srv/legacy -z bogus_t".into(),
                    hosts: None,
                }))
                .collect(),
                port_labels: vec![
                    SelinuxPortLabel {
                        protocol: "tcp".into(),
                        port: "8080".into(),
                        label_type: if odd {
                            "http_cache_port_t"
                        } else {
                            "http_port_t"
                        }
                        .into(),
                        disposition: Disposition::included(),
                        aggregate: None,
                    },
                    // Three labels: `var-a` and `var-b` share one.
                    SelinuxPortLabel {
                        protocol: "tcp".into(),
                        port: "8443".into(),
                        label_type: ["http_port_t", "http_port_t", "websm_port_t", "unreserved_port_t"]
                            [i]
                            .into(),
                        disposition: Disposition::included(),
                        aggregate: None,
                    },
                ],
                ..Default::default()
            });
            // A file every host has alike but for a password, as redaction
            // stores and records it.
            snap.redactions.push(RedactionFinding {
                path: "/etc/app/db.conf".into(),
                source: "file".into(),
                kind: RedactionKind::Inline,
                pattern: "password".into(),
                remediation: String::new(),
                line: Some(2),
                replacement: Some("REDACTED_PASSWORD_1".into()),
                detection_method: DetectionMethod::Pattern,
                confidence: Some(Confidence::High),
                finding_kind: Some(FindingKind::Password),
            });
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    ConfigFileEntry {
                        path: "/etc/app/db.conf".into(),
                        kind: ConfigFileKind::Unowned,
                        category: ConfigCategory::Other,
                        content: "user=app\npassword=REDACTED_PASSWORD_1\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    // Three versions: `var-a` and `var-b` share one.
                    ConfigFileEntry {
                        path: "/etc/app/tier.conf".into(),
                        kind: ConfigFileKind::Unowned,
                        category: ConfigCategory::Other,
                        content: format!("tier = {}\n", ["gold", "gold", "silver", "bronze"][i]),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    ConfigFileEntry {
                    path: "/etc/rhsm/syspurpose/syspurpose.json".into(),
                    kind: ConfigFileKind::Unowned,
                    category: ConfigCategory::Other,
                    content: format!(
                        "{{\"role\": \"Red Hat Enterprise Linux Server\", \"usage\": \"{}\"}}\n",
                        if odd {
                            "Development/Test"
                        } else {
                            "Production"
                        }
                    ),
                    // As a scan records a carriable class file (spec § 6.9).
                    disposition: Disposition::decided(
                        false,
                        Some(DefaultReason::MachineState {
                            member: CarriableMember::Syspurpose,
                        }),
                    ),
                    ..Default::default()
                },
                ],
            });
            snap
        })
        .collect()
}

/// The hosts of the `machine-state` fleet.
pub const MACHINE_STATE_HOSTS: [&str; 3] =
    ["ms-a.example.com", "ms-b.example.com", "ms-c.example.com"];

/// The `machine-state` fleet: three hosts and the machine-state rows a
/// fleet shows (spec § 6.9, § 9.2).
///
/// - `/etc/iscsi/initiatorname.iscsi` is captured on `ms-a`, its read
///   failed on `ms-b`, and `ms-c` never held it: one value at `warn`,
///   with a present host whose copy is unread and a host without it.
/// - `/etc/hostname` holds each host's own name: `Locked { machine_identity }`,
///   each host's value shown read-only.
/// - `syspurpose.json` is one version on `ms-a` and `ms-b` and another on
///   `ms-c`: configuration whose hosts differ, `machine_state_varies`.
///   `ms-b`'s operator included it, so the fleet counts one edited
///   include beside two untouched exclusions.
/// - `appsvc` is uid 1001 on `ms-a` and `ms-b` and 2001 on `ms-c`, its
///   home under `/var/lib/appsvc`: an account whose ids differ.
pub fn machine_state_hosts() -> Vec<InspectionSnapshot> {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::machine_state::{
        CarriableMember, MachineStateMember, WithheldConfigEntry,
    };
    use inspectah_core::types::ownership::{AccountSource, HostUser, UserLookup};
    const ISCSI: &str = "/etc/iscsi/initiatorname.iscsi";
    let member_entry = |path: &str, content: String, member: CarriableMember| ConfigFileEntry {
        path: path.into(),
        kind: ConfigFileKind::Unowned,
        category: ConfigCategory::Other,
        content,
        // As a scan records a carriable class file (spec § 6.9).
        disposition: Disposition::decided(false, Some(DefaultReason::MachineState { member })),
        ..Default::default()
    };
    MACHINE_STATE_HOSTS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut snap = fleet_host(name);
            let mut config = ConfigSection::default();
            config.files.push(member_entry(
                "/etc/hostname",
                format!("{name}\n"),
                CarriableMember::Hostname,
            ));
            config.files.push(member_entry(
                "/etc/rhsm/syspurpose/syspurpose.json",
                format!(
                    "{{\"role\": \"Red Hat Enterprise Linux Server\", \"usage\": \"{}\"}}\n",
                    if i == 2 {
                        "Development/Test"
                    } else {
                        "Production"
                    }
                ),
                CarriableMember::Syspurpose,
            ));
            if i == 1 {
                // The operator included this host's copy in its own
                // refine session: an edited include the fleet counts.
                let syspurpose = config.files.last_mut().expect("the entry just pushed");
                syspurpose.disposition = Disposition::Decided {
                    include: true,
                    reason: Some(DefaultReason::MachineState {
                        member: CarriableMember::Syspurpose,
                    }),
                    edited: true,
                };
            }
            match i {
                0 => config.files.push(member_entry(
                    ISCSI,
                    "InitiatorName=iqn.1994-05.com.redhat:0a1b2c3d4e5f\n".into(),
                    CarriableMember::IscsiInitiatorName,
                )),
                // The scan could not read its copy: a withheld row at the
                // member's own path (spec § 7.1).
                1 => config.withheld.push(WithheldConfigEntry {
                    path: ISCSI.into(),
                    kind: ConfigFileKind::Unowned,
                    package: None,
                    member: MachineStateMember::Carriable(CarriableMember::IscsiInitiatorName),
                    mode: Some(0o600),
                    size: Some(50),
                    aggregate: None,
                }),
                _ => {}
            }
            snap.config = Some(config);
            let uid = if i == 2 { 2001 } else { 1001 };
            let appsvc = AccountName::parse("appsvc").expect("an account name");
            snap.ownership = Some(OwnershipSection {
                paths: BTreeMap::from([(
                    Destination::new("/var/lib/appsvc").expect("a destination"),
                    PathRecord::Directory {
                        host: Ownership::Recorded {
                            owner: account_ref(uid, Some("appsvc".into())),
                            group: account_ref(uid, Some("appsvc".into())),
                            mode: Mode::try_from("0750".to_string()).expect("a mode"),
                        },
                        clamp: None,
                    },
                )]),
                users: BTreeMap::from([(
                    appsvc,
                    UserLookup::Found(HostUser {
                        uid,
                        primary_group: account_ref(uid, Some("appsvc".into())),
                        home: "/var/lib/appsvc".into(),
                        source: AccountSource::LocalFiles,
                        declared_by: None,
                    }),
                )]),
                ..Default::default()
            });
            snap
        })
        .collect()
}
