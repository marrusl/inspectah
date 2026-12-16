//! Never disabled (SELinux mode and policy spec decisions 15, 16 and 24;
//! § 9.1 "Never disabled"), on both export paths: the scan's `render_all`
//! and a refine session's export of the scan tarball.
//!
//! No exported file says `SELINUX=disabled`, no kargs.d file sets an
//! SELinux argument, and the host's own `/etc/selinux/config` never
//! reaches the image: the SELinux section claims it, so the image's mode
//! comes only from the Containerfile's mode lines.

use std::path::{Path, PathBuf};

use inspectah_core::baseline::{BaseSelinux, BaselineData};
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::selinux::{HostSelinuxMode, SelinuxMode, SelinuxModes, SelinuxSection};
use inspectah_pipeline::staging::StagingDir;
use proptest::prelude::*;

use crate::sysctl_hosts::{
    SysctlHost, export_session, reload, render_export, scan_selinux, session,
};

use SelinuxMode::{Disabled, Enforcing, Permissive};

/// The text no exported file may hold (decision 15).
const DISABLED_LINE: &str = "SELINUX=disabled";

/// Where the export stages kargs.d files.
const KARGS_DIR: &str = "config/usr/lib/bootc/kargs.d";

/// Names no kargs.d file may set (decision 16).
const KARGS_SELINUX_NAMES: [&str; 3] = ["selinux=", "enforcing=", "autorelabel"];

/// The host's SELinux configuration file.
const SELINUX_CONFIG: &str = "/etc/selinux/config";

/// Where the export would stage the host's SELinux configuration file.
const STAGED_SELINUX_CONFIG: &str = "config/etc/selinux/config";

/// The snapshot each export writes: the scan's record, never copied into
/// the image.
const SNAPSHOT_RECORD: &str = "inspection-snapshot.json";

/// `rpm -Va` flags for a config file whose content was edited.
const EDITED: &str = "S.5....T.";

/// The package that owns `/etc/selinux/config` on RHEL and Fedora.
const SELINUX_CONFIG_PACKAGE: &str = "selinux-policy";

/// Whether a check reads the snapshot record too. A snapshot that holds
/// the host's file records it there; the image never gets it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Record {
    Checked,
    Skipped,
}

/// Both exports of `snap`: the scan's, then a refine session's.
fn exports(snap: &InspectionSnapshot) -> [(&'static str, StagingDir); 2] {
    [
        ("scan export", render_export(snap)),
        ("refine export", export_session(&session(snap))),
    ]
}

/// Every file under `root`.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("the export tree reads") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

/// The never-disabled violations in one export tree, one line each.
fn never_disabled_violations(label: &str, root: &Path, record: Record) -> Vec<String> {
    let mut out = Vec::new();
    for path in walk(root) {
        let rel = path.strip_prefix(root).expect("under the export");
        if record == Record::Skipped && rel == Path::new(SNAPSHOT_RECORD) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.contains(DISABLED_LINE) {
            out.push(format!("{label}: {} holds {DISABLED_LINE}", rel.display()));
        }
        if rel.starts_with(KARGS_DIR) {
            for name in KARGS_SELINUX_NAMES {
                if text.contains(name) {
                    out.push(format!("{label}: {} holds {name}", rel.display()));
                }
            }
        }
    }
    if root.join(STAGED_SELINUX_CONFIG).exists() {
        out.push(format!("{label}: stages the host's {SELINUX_CONFIG}"));
    }
    out
}

/// Every check of both exports of `snap`.
fn both_exports_violations(label: &str, snap: &InspectionSnapshot, record: Record) -> Vec<String> {
    exports(snap)
        .iter()
        .flat_map(|(export, tree)| {
            never_disabled_violations(&format!("{label}, {export}"), tree.path(), record)
        })
        .collect()
}

/// The base's `SELINUX=` line, or the base the scan did not read.
#[derive(Debug, Clone, Copy)]
enum Base {
    Configured(SelinuxMode),
    /// A base whose /etc/selinux/config names no mode.
    Lineless,
    /// No baseline: the render takes the base as enforcing.
    Unread,
}

/// A RHEL 9.4 bootc base, the host's own release, with a targeted policy
/// and `base`'s `SELINUX=`.
fn baseline(base: Base) -> Option<BaselineData> {
    let configured = match base {
        Base::Configured(mode) => Some(mode),
        Base::Lineless => None,
        Base::Unread => return None,
    };
    Some(BaselineData {
        image_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        packages: Default::default(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            id: "rhel".into(),
            version_id: "9.4".into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: BaseSelinux {
            configured,
            policy_type: Some("targeted".into()),
            ..Default::default()
        },
    })
}

/// The host's edited `/etc/selinux/config` as an included config row,
/// as a scan that did not leave it to the SELinux section recorded it.
fn host_config_row(text: &str) -> ConfigFileEntry {
    ConfigFileEntry {
        path: SELINUX_CONFIG.into(),
        kind: ConfigFileKind::RpmOwnedModified,
        content: text.into(),
        rpm_va_flags: Some(EDITED.into()),
        package: Some(SELINUX_CONFIG_PACKAGE.into()),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// `snap` with the host's `/etc/selinux/config` among its config rows.
fn holding_host_config(snap: &InspectionSnapshot, text: &str) -> InspectionSnapshot {
    let mut held = snap.clone();
    held.config
        .get_or_insert_with(ConfigSection::default)
        .files
        .push(host_config_row(text));
    held
}

/// The `sed` line of the mode lines, run on its own until the policy
/// `RUN` takes it in.
fn sed_run(word: &str) -> String {
    format!("RUN sed -i 's/^SELINUX=.*/SELINUX={word}/' {SELINUX_CONFIG}")
}

/// A host whose `/etc/selinux/config` was edited, as `rpm -Va` reports
/// it, scanned through the SELinux and config inspectors, then on each
/// base and through both exports, as scanned and from a snapshot that
/// already holds the file as a config row: no export stages the file or
/// says `SELINUX=disabled`, and the only line in the Containerfile that
/// sets the image's mode is the mode lines' `sed`.
#[test]
fn host_selinux_config_never_reaches_the_image() {
    struct HostCase {
        label: &'static str,
        config: &'static str,
        /// `/sys/fs/selinux/enforce`, absent when SELinux is off.
        enforce: Option<&'static str>,
        /// The FIXME's policy type, when the host's is not the base's.
        other_type: Option<&'static str>,
        /// The `sed` word on a base configured permissive, lineless and
        /// enforcing, in that order.
        sed: [Option<&'static str>; 3],
    }
    let cases = [
        HostCase {
            label: "host SELINUX=disabled",
            config: "SELINUX=disabled\nSELINUXTYPE=targeted\n",
            enforce: None,
            other_type: None,
            sed: [None, None, Some("permissive")],
        },
        HostCase {
            label: "host SELINUXTYPE=mls",
            config: "SELINUX=enforcing\nSELINUXTYPE=mls\n",
            enforce: Some("1\n"),
            other_type: Some("mls"),
            sed: [Some("enforcing"), None, None],
        },
    ];
    let bases = [
        ("base permissive", Base::Configured(Permissive)),
        ("base lineless", Base::Lineless),
        ("base enforcing", Base::Configured(Enforcing)),
    ];
    let mut failures = Vec::new();
    for case in cases {
        let mut host = SysctlHost::new()
            .file(SELINUX_CONFIG, case.config)
            .rpm_owned(SELINUX_CONFIG, SELINUX_CONFIG_PACKAGE)
            .rpm_va(EDITED, SELINUX_CONFIG);
        if let Some(enforce) = case.enforce {
            host = host.file("/sys/fs/selinux/enforce", enforce);
        }
        let scanned = scan_selinux(host);
        if let Some(row) = scanned
            .config
            .iter()
            .flat_map(|c| &c.files)
            .find(|f| f.path == SELINUX_CONFIG)
        {
            failures.push(format!(
                "{}: the scan records {SELINUX_CONFIG} as a config row: {row:?}",
                case.label
            ));
        }
        for (held, snap, record) in [
            ("as scanned", scanned.clone(), Record::Checked),
            (
                "snapshot holds the file",
                holding_host_config(&scanned, case.config),
                Record::Skipped,
            ),
        ] {
            for ((base_label, base), want_sed) in bases.iter().zip(case.sed) {
                let label = format!("{}, {held}, {base_label}", case.label);
                let mut snap = snap.clone();
                snap.baseline = baseline(*base);
                let snap = reload(&snap);
                for (export, tree) in exports(&snap) {
                    let label = format!("{label}, {export}");
                    failures.extend(never_disabled_violations(&label, tree.path(), record));
                    let containerfile = std::fs::read_to_string(tree.path().join("Containerfile"))
                        .expect("the export has a Containerfile");
                    let mode_setters: Vec<&str> = containerfile
                        .lines()
                        .filter(|l| !l.starts_with('#') && l.contains("SELINUX"))
                        .collect();
                    let want: Vec<String> = want_sed.map(sed_run).into_iter().collect();
                    if mode_setters != want {
                        failures.push(format!(
                            "{label}: mode set by {mode_setters:?}, want {want:?}"
                        ));
                    }
                    if let Some(other) = case.other_type
                        && !containerfile
                            .lines()
                            .any(|l| l.starts_with("# FIXME") && l.contains(other))
                    {
                        failures.push(format!("{label}: no FIXME naming {other}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A host's mode facts: `SELINUX=`, `selinux=`, `enforcing=`, `getenforce`.
fn host(
    configured: Option<SelinuxMode>,
    kernel_selinux: Option<bool>,
    kernel_enforcing: Option<bool>,
    running: Option<SelinuxMode>,
) -> HostSelinuxMode {
    HostSelinuxMode {
        configured,
        policy_type: configured.map(|_| "targeted".to_string()),
        kernel_selinux,
        kernel_enforcing,
        running,
    }
}

/// Every snapshot fixture at the current schema, by path.
fn renderable_fixtures() -> Vec<(String, InspectionSnapshot)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/fixtures");
    let mut pending = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("a fixture directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let json = std::fs::read_to_string(&path).expect("a fixture");
            let version = serde_json::from_str::<serde_json::Value>(&json)
                .ok()
                .and_then(|v| v.get("schema_version").and_then(|v| v.as_u64()));
            if version != Some(u64::from(SCHEMA_VERSION)) {
                continue;
            }
            let name = path
                .strip_prefix(&root)
                .expect("under the fixture directory")
                .to_string_lossy()
                .into_owned();
            let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
                .unwrap_or_else(|e| panic!("{name} does not load: {e}"));
            found.push((name, snap));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Every fixture through both exports: as recorded; with its host booted
/// disabled by `selinux=0` on a base configured disabled; and that host
/// with its own `/etc/selinux/config` saying `SELINUX=disabled` among the
/// snapshot's config rows.
#[test]
fn selinux_mode_never_disabled_over_fixtures() {
    let fixtures = renderable_fixtures();
    assert!(!fixtures.is_empty(), "no fixture at the current schema");
    let mut failures = Vec::new();
    for (name, snap) in fixtures {
        let mut worst = snap.clone();
        worst.selinux.get_or_insert_with(Default::default).mode =
            SelinuxModes::Host(host(Some(Disabled), Some(false), Some(false), None));
        let kb = worst.kernel_boot.get_or_insert_with(Default::default);
        kb.cmdline.push_str(" selinux=0 enforcing=0 autorelabel=1");
        if let Some(base) = worst.baseline.as_mut() {
            base.selinux.configured = Some(Disabled);
        }
        let carried = holding_host_config(&worst, "SELINUX=disabled\nSELINUXTYPE=targeted\n");
        for (variant, snap, record) in [
            ("as recorded", &snap, Record::Checked),
            ("booted disabled", &worst, Record::Checked),
            ("host config held", &carried, Record::Skipped),
        ] {
            failures.extend(both_exports_violations(
                &format!("{name} ({variant})"),
                snap,
                record,
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn mode() -> impl Strategy<Value = Option<SelinuxMode>> {
    prop_oneof![
        Just(None),
        Just(Some(Enforcing)),
        Just(Some(Permissive)),
        Just(Some(Disabled)),
    ]
}

fn host_mode() -> impl Strategy<Value = HostSelinuxMode> {
    (
        mode(),
        proptest::option::of(any::<bool>()),
        proptest::option::of(any::<bool>()),
        mode(),
    )
        .prop_map(|(configured, sel, enf, running)| host(configured, sel, enf, running))
}

fn base() -> impl Strategy<Value = Base> {
    prop_oneof![
        Just(Base::Unread),
        Just(Base::Lineless),
        mode().prop_map(|m| m.map_or(Base::Lineless, Base::Configured)),
    ]
}

/// The kernel arguments a generated host may carry.
const KARG_POOL: [&str; 7] = [
    "selinux=0",
    "selinux=1",
    "enforcing=0",
    "enforcing=1",
    "autorelabel=1",
    "autorelabel",
    "nosmt=force",
];

proptest! {
    // No regression file: a failure prints its minimal input instead.
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Generated hosts and fleets, over every base and through both
    /// exports: no file says `SELINUX=disabled`, and no kargs.d file sets
    /// an SELinux argument.
    #[test]
    fn selinux_mode_never_disabled_over_generated_snapshots(
        hosts in proptest::collection::vec(host_mode(), 1..4),
        fleet in any::<bool>(),
        karg_mask in proptest::collection::vec(any::<bool>(), KARG_POOL.len()),
        base in base(),
    ) {
        let modes = if fleet {
            SelinuxModes::Fleet {
                hosts: hosts
                    .into_iter()
                    .enumerate()
                    .map(|(i, h)| (format!("host{i}"), h))
                    .collect(),
            }
        } else {
            SelinuxModes::Host(hosts.into_iter().next().expect("one host"))
        };
        let cmdline: Vec<&str> = KARG_POOL
            .iter()
            .zip(karg_mask)
            .filter_map(|(arg, keep)| keep.then_some(*arg))
            .collect();
        let mut snap = InspectionSnapshot::new();
        snap.selinux = Some(SelinuxSection {
            mode: modes,
            ..Default::default()
        });
        snap.kernel_boot = Some(KernelBootSection {
            cmdline: cmdline.join(" "),
            ..Default::default()
        });
        snap.baseline = baseline(base);
        let violations = both_exports_violations("generated", &snap, Record::Checked);
        prop_assert!(violations.is_empty(), "{}", violations.join("\n"));
    }
}
