//! Report labels and sentences come from the catalog.
//!
//! The HTML report and the audit markdown name every advisory by its
//! catalog label, show a full-shadow unit file as a carried file with the
//! `full_shadow` advisory (never as a synthesized services row), and give
//! each row's reason as its catalog sentence. No wire key is display text.

use inspectah_core::baseline::{BaseModule, BaseSelinux, PortLabelKey};
use inspectah_core::catalog;
use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::machine_state::CarriableMember;
use inspectah_core::types::rpm::{PackageEntry, RpmSection};
use inspectah_core::types::selinux::{
    CilDigest, FcontextFileType, FcontextRule, HostSelinuxMode, LocalModule, ModuleName,
    ModuleVariant, SelinuxBoolean, SelinuxContext, SelinuxMode, SelinuxModes,
    SelinuxModuleConflict, SelinuxPortLabel, SelinuxSection,
};
use inspectah_core::types::storage::{StorageSection, UnbackedVarAdvisory};
use inspectah_core::types::units::{
    CarriedUnit, PresetDefault, SystemdDropIn, UnitFragment, UnitName, UnitSection, UnitState,
    UnitStateChange, UnitSubject,
};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory, ShadowType};
use inspectah_pipeline::render::md_literal::{md_code, md_code_cell};
use inspectah_pipeline::render::{audit, readme, report};

const SHADOW_PATH: &str = "/etc/systemd/system/sshd.service";

fn html_of(snap: &InspectionSnapshot) -> String {
    report::render_report(
        snap,
        &inspectah_core::traits::renderer::RenderContext { target: None },
    )
}

/// `text` as minijinja's HTML escaping writes it.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
        .replace('/', "&#x2f;")
}

fn audit_of(snap: &InspectionSnapshot) -> String {
    audit::render_audit(snap, &Default::default())
}

fn unit_name(name: &str) -> UnitName {
    name.to_owned().try_into().expect("valid unit name")
}

/// A carried unit from the vendor directory.
fn carried(name: &str) -> CarriedUnit {
    let name = unit_name(name);
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package: None,
    };
    CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

fn state_change(name: &str, disposition: Disposition) -> UnitStateChange {
    let mut sc = UnitStateChange::new(
        carried(name),
        UnitState::Enabled,
        Some(PresetDefault::Disable),
    )
    .expect("an enabled vendor unit is a state change");
    sc.disposition = disposition;
    sc
}

fn full_shadow(include: bool) -> SystemdDropIn {
    SystemdDropIn {
        unit: "sshd.service".into(),
        path: SHADOW_PATH.into(),
        content: "[Service]\nExecStart=/usr/sbin/sshd -D\n".into(),
        disposition: Disposition::from_bool(include),
        shadow_type: Some(ShadowType::FullShadow),
        ..Default::default()
    }
}

/// A host whose only unit finding is a full shadow at its preset: no
/// state change names `sshd.service`.
fn full_shadow_snapshot(include: bool) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.units = Some(UnitSection {
        drop_ins: vec![full_shadow(include)],
        ..Default::default()
    });
    snap
}

/// The text of the HTML section whose `<details>` id is `id`.
fn html_section<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html
        .find(&format!("<details id=\"{id}\""))
        .unwrap_or_else(|| panic!("section {id} renders"));
    let rest = &html[start..];
    let end = rest.find("</details>").unwrap_or(rest.len());
    &rest[..end]
}

/// The `### Advisories` subsection of the audit group headed `group`.
fn audit_advisories<'a>(md: &'a str, group: &str) -> &'a str {
    let after = md
        .split_once(&format!("## {group}\n"))
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("group {group} renders: {md}"));
    let body = after.split("\n## ").next().unwrap_or(after);
    body.split_once("### Advisories")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("group {group} has an Advisories subsection: {body}"))
}

fn full_shadow_label() -> &'static str {
    catalog::label("full_shadow").expect("the catalog names full_shadow")
}

#[test]
fn full_shadow_reported_as_carried_with_advisory() {
    let snap = full_shadow_snapshot(true);
    let html = html_of(&snap);
    let units = html_section(&html, "units");

    // No synthesized services row, and no wire key anywhere.
    assert!(
        !html.contains("full_shadow"),
        "the wire key is not display text: {units}"
    );
    assert!(
        !html.contains("preset-matched"),
        "no services row is synthesized for the shadow: {units}"
    );

    // The file is among the carried unit files, as included.
    let files = units
        .split_once("Unit Files")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("the units section lists its unit files: {units}"));
    let table = files.split("</table>").next().unwrap_or(files);
    let row = table
        .split("<tr>")
        .find(|row| row.contains(&escaped(SHADOW_PATH)))
        .unwrap_or_else(|| panic!("the shadow is a unit file row: {table}"));
    assert!(row.contains("include"), "the shadow is carried: {row}");

    // Listed under Advisories with its label and sentence.
    let advisories = units
        .split_once("Advisories")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("the units section lists advisories: {units}"));
    assert!(advisories.contains(&escaped(SHADOW_PATH)), "{advisories}");
    assert!(
        advisories.contains(&escaped(full_shadow_label())),
        "the advisory is named by its label: {advisories}"
    );
    assert!(
        advisories.contains(&escaped(&catalog::sentence(&CarryAdvisory::FullShadow))),
        "the advisory says why: {advisories}"
    );

    // Not counted as informational: the group summary counts no advisory.
    assert!(
        !html.contains("advisories]"),
        "a carried file is not counted informational: {html}"
    );

    // Audit: the line carries the label and says the file is carried.
    let md = audit_of(&snap);
    let section = audit_advisories(&md, "Services & Scheduling");
    let line = section
        .lines()
        .find(|line| line.contains(SHADOW_PATH))
        .unwrap_or_else(|| panic!("the shadow is an advisory line: {section}"));
    assert!(
        line.contains(&format!("**{}:**", full_shadow_label())),
        "{line}"
    );
    assert!(line.contains("The image carries this file."), "{line}");
    assert!(!md.contains("full_shadow"), "{md}");

    // An excluded shadow is an excluded row that still has the advisory.
    let excluded = full_shadow_snapshot(false);
    let html = html_of(&excluded);
    let units = html_section(&html, "units");
    let row = units
        .split("<tr>")
        .find(|row| row.contains(&escaped(SHADOW_PATH)))
        .unwrap_or_else(|| panic!("the excluded shadow is still a unit file row: {units}"));
    assert!(row.contains("exclude"), "{row}");
    assert!(units.contains(&escaped(full_shadow_label())), "{units}");
    let md = audit_of(&excluded);
    let line = audit_advisories(&md, "Services & Scheduling")
        .lines()
        .find(|line| line.contains(SHADOW_PATH))
        .expect("the excluded shadow keeps its advisory line")
        .to_string();
    assert!(
        line.contains("The image does not carry this file"),
        "{line}"
    );
}

#[test]
fn audit_advisory_lines_carry_labels() {
    let mut snap = full_shadow_snapshot(true);
    snap.storage = Some(StorageSection {
        unbacked_var_advisory: Some(UnbackedVarAdvisory {
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::UnbackedVarDir,
                    "No tmpfiles.d backing for these directories",
                )),
            },
            paths: vec!["/var/lib/foo".into(), "/var/cache/bar".into()],
        }),
        ..Default::default()
    });
    let advisory_entry = |path: &str, advisory_type: AdvisoryType| ConfigFileEntry {
        path: path.into(),
        disposition: Disposition::Informational {
            advisory: Some(ReportAdvisory::new(advisory_type, "stored rationale")),
        },
        ..Default::default()
    };
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            advisory_entry("/etc/init.d/legacy-app", AdvisoryType::Modernization),
            advisory_entry("/etc/alternatives/java", AdvisoryType::CrossTreeSymlink),
            advisory_entry("/etc/big.conf", AdvisoryType::ContentNotCaptured),
        ],
    });

    let md = audit_of(&snap);
    let expected = [
        ("Storage", "/var/lib/foo", "unbacked_var_dir"),
        ("Storage", "/var/cache/bar", "unbacked_var_dir"),
        (
            "System Configuration",
            "/etc/init.d/legacy-app",
            "modernization",
        ),
        (
            "System Configuration",
            "/etc/alternatives/java",
            "cross_tree_symlink",
        ),
        (
            "System Configuration",
            "/etc/big.conf",
            "content_not_captured",
        ),
        ("Services & Scheduling", SHADOW_PATH, "full_shadow"),
    ];
    for (group, path, key) in expected {
        let label = catalog::label(key).expect("every advisory key has a label");
        let line = audit_advisories(&md, group)
            .lines()
            .find(|line| line.contains(path))
            .unwrap_or_else(|| panic!("{path} is an advisory line in {group}: {md}"));
        assert!(
            line.starts_with(&format!("- ℹ **{label}:** ")),
            "{path}'s line leads with its label: {line}"
        );
        assert!(!line.contains(key), "no wire key on the line: {line}");
    }

    // The HTML report's /var advisory: under Advisories, by its label,
    // with the stored rationale and the directory inventory.
    let html = html_of(&snap);
    let storage = html_section(&html, "storage");
    let advisories = storage
        .split_once("Advisories")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("the storage section lists advisories: {storage}"));
    let var_label = catalog::label("unbacked_var_dir").expect("a label");
    assert!(advisories.contains(&escaped(var_label)), "{advisories}");
    assert!(
        advisories.contains(&escaped("No tmpfiles.d backing for these directories")),
        "{advisories}"
    );
    assert!(!storage.contains("unbacked_var_dir"), "{storage}");

    // Every advisory line in the report has a label, not just these.
    for section in md.split("### Advisories").skip(1) {
        let block = section.split("\n#").next().unwrap_or(section);
        for line in block.lines().filter(|line| line.starts_with("- ")) {
            assert!(line.starts_with("- ℹ **"), "unlabelled line: {line}");
        }
    }
}

#[test]
fn report_rows_render_reason_sentence() {
    let package = |name: &str, disposition: Disposition| PackageEntry {
        name: name.into(),
        version: "1.0".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        disposition,
        ..Default::default()
    };
    let config = |path: &str, disposition: Disposition| ConfigFileEntry {
        path: path.into(),
        disposition,
        ..Default::default()
    };

    // One row per reason group: name, host fact, context, fleet-only and
    // a lock.
    let name_reason = DefaultReason::RuntimeUpdater;
    let host_fact = DefaultReason::InstallerDefault;
    let context = DefaultReason::InstalledWith {
        parents: vec!["httpd.x86_64".into()],
    };
    let fleet_only = DefaultReason::NotOnEveryHost;
    let machine_state = DefaultReason::MachineState {
        member: CarriableMember::Hostname,
    };
    let lock = LockReason::IncompatibleService;
    let package_lock = LockReason::InstallerPlatform;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            package("mod_ssl", Disposition::decided(true, Some(context.clone()))),
            package(
                "anaconda-tools",
                Disposition::decided(false, Some(host_fact.clone())),
            ),
            package(
                "anaconda-core",
                Disposition::Locked {
                    reason: package_lock.clone(),
                },
            ),
        ],
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                content: MACHINE_VALUE.into(),
                ..config(
                    "/etc/hostname",
                    Disposition::decided(false, Some(machine_state.clone())),
                )
            },
            config(
                "/etc/app.conf",
                Disposition::decided(true, Some(fleet_only.clone())),
            ),
        ],
    });
    snap.units = Some(UnitSection {
        drop_ins: vec![SystemdDropIn {
            unit: "app.service".into(),
            path: DROP_IN_PATH.into(),
            content: "[Service]\nNice=5\n".into(),
            disposition: Disposition::decided(false, Some(fleet_only.clone())),
            shadow_type: Some(ShadowType::DropIn),
            ..Default::default()
        }],
        state_changes: vec![
            state_change(
                "dnf-automatic.service",
                Disposition::decided(true, Some(name_reason.clone())),
            ),
            state_change(
                "kdump.service",
                Disposition::Locked {
                    reason: lock.clone(),
                },
            ),
        ],
        ..Default::default()
    });

    let html = html_of(&snap);
    let rows: [(&str, &str, String, &str); 7] = [
        (
            "packages",
            "mod_ssl",
            catalog::sentence(&context),
            "installed_with",
        ),
        (
            "packages",
            "anaconda-tools",
            catalog::sentence(&host_fact),
            "installer_default",
        ),
        (
            "packages",
            "anaconda-core",
            catalog::sentence(&package_lock),
            "installer_platform",
        ),
        (
            "config-files",
            "/etc/hostname",
            catalog::sentence(&machine_state),
            "machine_state",
        ),
        (
            "config-files",
            "/etc/app.conf",
            catalog::sentence(&fleet_only),
            "not_on_every_host",
        ),
        (
            "units",
            "dnf-automatic.service",
            catalog::sentence(&name_reason),
            "runtime_updater",
        ),
        (
            "units",
            "kdump.service",
            catalog::sentence(&lock),
            "incompatible_service",
        ),
    ];
    for (section, subject, sentence, key) in &rows {
        let body = html_section(&html, section);
        let row = body
            .split("<tr>")
            .find(|row| row.contains(&format!("<td>{}</td>", escaped(subject))))
            .unwrap_or_else(|| panic!("{subject} is a row in {section}: {body}"));
        assert!(
            row.contains(&escaped(sentence)),
            "{subject}'s row gives its reason {sentence:?}: {row}"
        );
        assert!(!html.contains(key), "no wire key {key} in the report");
    }

    // The unit file row carries its reason too.
    let units = html_section(&html, "units");
    let row = units
        .split("<tr>")
        .find(|row| row.contains(&escaped(DROP_IN_PATH)))
        .unwrap_or_else(|| panic!("the drop-in is a unit file row: {units}"));
    assert!(
        row.contains(&escaped(&catalog::sentence(&fleet_only))),
        "{row}"
    );

    // The audit gives the reason on every decided row, the excluded and
    // locked ones included: table rows escape for a cell, list lines for
    // a code span.
    let md = audit_of(&snap);
    let cell = |reason: &dyn erased::Reason| reason.sentence_with(&md_code_cell);
    let list = |reason: &dyn erased::Reason| reason.sentence_with(&md_code);
    for (subject, sentence) in [
        ("| `mod_ssl` |", cell(&context)),
        ("| `anaconda-tools` |", cell(&host_fact)),
        ("| `anaconda-core` |", cell(&package_lock)),
        ("| dnf-automatic.service |", cell(&name_reason)),
        ("| kdump.service |", cell(&lock)),
        ("- `/etc/hostname`", list(&machine_state)),
        ("- `/etc/app.conf`", list(&fleet_only)),
    ] {
        let line = md
            .lines()
            .find(|line| line.starts_with(subject))
            .unwrap_or_else(|| panic!("{subject} is an audit row: {md}"));
        assert!(line.contains(&sentence), "{subject}: {line}");
    }
    for key in [
        "installed_with",
        "installer_default",
        "installer_platform",
        "machine_state",
        "not_on_every_host",
        "runtime_updater",
        "incompatible_service",
    ] {
        assert!(!md.contains(key), "no wire key {key} in the audit");
    }

    // No machine-state value in either report: the path and the member
    // only.
    assert!(!html.contains(MACHINE_VALUE), "{html}");
    assert!(!md.contains(MACHINE_VALUE), "{md}");
}

/// The value `/etc/hostname` holds in the reason test: a machine-state
/// value, which no report prints.
const MACHINE_VALUE: &str = "build-host-7f3a.example.internal";

/// A drop-in row with a reason, in the reason test.
const DROP_IN_PATH: &str = "/etc/systemd/system/app.service.d/override.conf";

/// The reasons the test renders, as one type for the closures above.
mod erased {
    use inspectah_core::catalog;
    use inspectah_core::defaults::reasons::{DefaultReason, LockReason};

    pub trait Reason {
        fn sentence_with(&self, escape: &dyn Fn(&str) -> String) -> String;
    }

    impl Reason for DefaultReason {
        fn sentence_with(&self, escape: &dyn Fn(&str) -> String) -> String {
            catalog::sentence_with(self, escape)
        }
    }

    impl Reason for LockReason {
        fn sentence_with(&self, escape: &dyn Fn(&str) -> String) -> String {
            catalog::sentence_with(self, escape)
        }
    }
}

/// A full shadow the operator kept included but the export does not
/// write: an included config row needs the shadow's path as a directory,
/// so the stager withholds both as an ancestor conflict. The audit must
/// not say the image carries it.
#[test]
fn an_included_but_withheld_full_shadow_is_not_called_carried() {
    let mut snap = full_shadow_snapshot(true);
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: format!("{SHADOW_PATH}/child.conf"),
            content: "[Service]\nNice=5\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });

    let md = audit_of(&snap);
    let line = audit_advisories(&md, "Services & Scheduling")
        .lines()
        .find(|line| line.contains(SHADOW_PATH))
        .unwrap_or_else(|| panic!("the shadow keeps its advisory line: {md}"))
        .to_string();
    assert!(!line.contains("The image carries this file."), "{line}");
    assert!(
        line.contains("The image does not carry this file: the export withholds it"),
        "{line}"
    );
}

/// Host text a catalog sentence substitutes is literal in the audit: a
/// value holding Markdown or HTML is a code span, never markup.
#[test]
fn audit_reason_values_are_literal_markdown() {
    const EVIL_PARENT: &str = "<img src=x>|**bold**";
    const EVIL_PACKAGE: &str = "[link](http://example.invalid) `tick`";
    let context = DefaultReason::InstalledWith {
        parents: vec![EVIL_PARENT.into()],
    };
    let leftover = DefaultReason::RemovedPackageLeftover {
        package: EVIL_PACKAGE.into(),
    };
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "mod_ssl".into(),
            version: "1.0".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            disposition: Disposition::decided(true, Some(context.clone())),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/leftover.conf".into(),
            disposition: Disposition::decided(false, Some(leftover.clone())),
            ..Default::default()
        }],
    });

    let md = audit_of(&snap);
    assert!(
        md.contains(&catalog::sentence_with(&context, &md_code_cell)),
        "{md}"
    );
    assert!(md.contains(&md_code_cell(EVIL_PARENT)), "{md}");
    assert!(
        md.contains(&catalog::sentence_with(&leftover, &md_code)),
        "{md}"
    );
    assert!(md.contains(&md_code(EVIL_PACKAGE)), "{md}");
    // Outside its code spans the audit holds neither value.
    let outside = md
        .replace(&md_code_cell(EVIL_PARENT), "")
        .replace(&md_code(EVIL_PACKAGE), "");
    for raw in [EVIL_PARENT, EVIL_PACKAGE] {
        assert!(!outside.contains(raw), "{raw:?} outside a code span: {md}");
    }

    // The HTML report escapes the same values through its template engine.
    let html = html_of(&snap);
    assert!(!html.contains(EVIL_PARENT), "raw markup in the HTML report");
    assert!(html.contains(&escaped(EVIL_PARENT)), "{html}");
}

/// Every snapshot fixture at the current schema, by path under
/// `testdata/fixtures`. Older-schema fixtures exist to be refused, and
/// JSON files that are not snapshots have no `schema_version`.
// Reads the repository's recorded fixtures, not host files.
#[allow(clippy::disallowed_methods)]
fn current_fixtures() -> Vec<(String, InspectionSnapshot)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/fixtures");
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
                .expect("under fixtures")
                .display()
                .to_string();
            let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
                .unwrap_or_else(|e| {
                    panic!("{name} is at the current schema but does not load: {e}")
                });
            found.push((name, snap));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// A single host's snapshot with these mode facts, on a base configured
/// enforcing as the RHEL bases are.
fn mode_snapshot(host: HostSelinuxMode) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot {
        selinux: Some(SelinuxSection {
            mode: SelinuxModes::Host(host),
            ..Default::default()
        }),
        ..InspectionSnapshot::new()
    };
    snap.baseline.selinux.configured = Some(SelinuxMode::Enforcing);
    snap
}

/// The README never recommends `--enforce-container-sigpolicy` on the
/// strength of SELinux (spec decision 25): not for any fixture, and not
/// for a host enforcing in every fact the scan records.
#[test]
fn readme_has_no_sigpolicy_flag() {
    let fixtures = current_fixtures();
    assert!(!fixtures.is_empty(), "no fixture at the current schema");
    let enforcing = mode_snapshot(HostSelinuxMode {
        configured: Some(SelinuxMode::Enforcing),
        policy_type: Some("targeted".into()),
        kernel_selinux: Some(true),
        kernel_enforcing: Some(true),
        running: Some(SelinuxMode::Enforcing),
    });
    for (name, snap) in fixtures
        .iter()
        .map(|(name, snap)| (name.as_str(), snap))
        .chain([("an enforcing host", &enforcing)])
    {
        let md = readme::render_readme(snap);
        assert!(
            !md.contains("--enforce-container-sigpolicy"),
            "{name}: {md}"
        );
    }
}

/// The audit report and the HTML report name the mode the host boots
/// with, not the one `getenforce` reported at scan time.
#[test]
fn mode_label_is_the_boot_mode() {
    let snap = mode_snapshot(HostSelinuxMode {
        configured: Some(SelinuxMode::Permissive),
        running: Some(SelinuxMode::Enforcing),
        ..Default::default()
    });
    assert!(
        audit_of(&snap).contains("- **Mode:** permissive"),
        "{}",
        audit_of(&snap)
    );
    let security = html_section(&html_of(&snap), "security").to_string();
    assert!(security.contains("<dd>permissive</dd>"), "{security}");
    assert!(!security.contains("nforcing"), "{security}");

    let unread = mode_snapshot(HostSelinuxMode::default());
    assert!(
        !audit_of(&unread).contains("- **Mode:**"),
        "{}",
        audit_of(&unread)
    );
}

/// The audit report's Mode row gives the mode the host boots with, what
/// set it, and the image's mode (SELinux mode and policy spec § 7.4).
#[test]
fn audit_mode_row() {
    // (case, host facts, the Mode row)
    let cases = [
        (
            "config enforcing",
            HostSelinuxMode {
                configured: Some(SelinuxMode::Enforcing),
                running: Some(SelinuxMode::Enforcing),
                ..Default::default()
            },
            "- **Mode:** enforcing, set by /etc/selinux/config; the image boots enforcing",
        ),
        (
            "config permissive",
            HostSelinuxMode {
                configured: Some(SelinuxMode::Permissive),
                running: Some(SelinuxMode::Permissive),
                ..Default::default()
            },
            "- **Mode:** permissive, set by /etc/selinux/config; the image boots permissive",
        ),
        (
            "enforcing=0 over config enforcing",
            HostSelinuxMode {
                configured: Some(SelinuxMode::Enforcing),
                kernel_enforcing: Some(false),
                running: Some(SelinuxMode::Permissive),
                ..Default::default()
            },
            "- **Mode:** permissive, set by enforcing=0 on the kernel command line; the image \
             boots permissive",
        ),
        (
            "selinux=0 over config enforcing",
            HostSelinuxMode {
                configured: Some(SelinuxMode::Enforcing),
                kernel_selinux: Some(false),
                ..Default::default()
            },
            "- **Mode:** disabled, set by selinux=0 on the kernel command line; the image boots \
             permissive",
        ),
        (
            "config disabled",
            HostSelinuxMode {
                configured: Some(SelinuxMode::Disabled),
                ..Default::default()
            },
            "- **Mode:** disabled, set by /etc/selinux/config; the image boots permissive",
        ),
        (
            "no config line",
            HostSelinuxMode {
                running: Some(SelinuxMode::Enforcing),
                ..Default::default()
            },
            "- **Mode:** enforcing, set by the running mode; /etc/selinux/config names none; \
             the image boots enforcing",
        ),
    ];
    for (case, host, row) in cases {
        let md = audit_of(&mode_snapshot(host));
        let rows: Vec<&str> = md
            .lines()
            .filter(|l| l.starts_with("- **Mode:**"))
            .collect();
        assert_eq!(rows, vec![row], "{case}:\n{md}");
    }
}

/// A host whose running mode is not the mode it boots with gets one row
/// saying both; a host whose two agree gets none.
#[test]
fn audit_running_differs_row() {
    const RUNNING: &str = "- **Running mode";
    let differs = audit_of(&mode_snapshot(HostSelinuxMode {
        configured: Some(SelinuxMode::Permissive),
        running: Some(SelinuxMode::Enforcing),
        ..Default::default()
    }));
    let rows: Vec<&str> = differs.lines().filter(|l| l.starts_with(RUNNING)).collect();
    assert_eq!(
        rows,
        vec![
            "- **Running mode:** enforcing at scan time; the host boots permissive, and the \
             image follows the boot mode"
        ],
        "{differs}"
    );

    let agrees = audit_of(&mode_snapshot(HostSelinuxMode {
        configured: Some(SelinuxMode::Permissive),
        running: Some(SelinuxMode::Permissive),
        ..Default::default()
    }));
    assert!(!agrees.contains(RUNNING), "{agrees}");

    // In a fleet the row names the host.
    let mut fleet = InspectionSnapshot {
        selinux: Some(SelinuxSection {
            mode: SelinuxModes::Fleet {
                hosts: [
                    (
                        "web-1".to_string(),
                        HostSelinuxMode {
                            configured: Some(SelinuxMode::Enforcing),
                            running: Some(SelinuxMode::Permissive),
                            ..Default::default()
                        },
                    ),
                    (
                        "web-2".to_string(),
                        HostSelinuxMode {
                            configured: Some(SelinuxMode::Enforcing),
                            running: Some(SelinuxMode::Enforcing),
                            ..Default::default()
                        },
                    ),
                ]
                .into(),
            },
            ..Default::default()
        }),
        ..InspectionSnapshot::new()
    };
    fleet.baseline.selinux.configured = Some(SelinuxMode::Enforcing);
    let md = audit_of(&fleet);
    let rows: Vec<&str> = md.lines().filter(|l| l.starts_with(RUNNING)).collect();
    assert_eq!(
        rows,
        vec![format!(
            "- **Running mode on {}:** permissive at scan time; the host boots enforcing, and \
             the image follows the boot mode",
            md_code("web-1")
        )],
        "{md}"
    );

    // In a mixed fleet the image boots permissive, so a host that boots
    // enforcing is not followed: its row says what the image boots.
    let mut mixed = InspectionSnapshot {
        selinux: Some(SelinuxSection {
            mode: SelinuxModes::Fleet {
                hosts: [
                    (
                        "web-1".to_string(),
                        HostSelinuxMode {
                            configured: Some(SelinuxMode::Enforcing),
                            running: Some(SelinuxMode::Permissive),
                            ..Default::default()
                        },
                    ),
                    (
                        "web-2".to_string(),
                        HostSelinuxMode {
                            configured: Some(SelinuxMode::Permissive),
                            running: Some(SelinuxMode::Permissive),
                            ..Default::default()
                        },
                    ),
                ]
                .into(),
            },
            ..Default::default()
        }),
        ..InspectionSnapshot::new()
    };
    mixed.baseline.selinux.configured = Some(SelinuxMode::Enforcing);
    let md = audit_of(&mixed);
    let rows: Vec<&str> = md.lines().filter(|l| l.starts_with(RUNNING)).collect();
    assert_eq!(
        rows,
        vec![format!(
            "- **Running mode on {}:** permissive at scan time; the host boots enforcing; the \
             image boots permissive",
            md_code("web-1")
        )],
        "{md}"
    );
}

/// The HTML report shows the mode each host boots with where it showed
/// `getenforce`'s word: one word for a host, a count per mode for a fleet.
#[test]
fn html_shows_booted_mode() {
    let single = mode_snapshot(HostSelinuxMode {
        configured: Some(SelinuxMode::Enforcing),
        kernel_enforcing: Some(false),
        running: Some(SelinuxMode::Enforcing),
        ..Default::default()
    });
    let security = html_section(&html_of(&single), "security").to_string();
    assert!(security.contains("<dd>permissive</dd>"), "{security}");
    assert!(!security.contains("nforcing"), "{security}");

    let host = |configured| HostSelinuxMode {
        configured: Some(configured),
        running: Some(SelinuxMode::Enforcing),
        ..Default::default()
    };
    let fleet = InspectionSnapshot {
        selinux: Some(SelinuxSection {
            mode: SelinuxModes::Fleet {
                hosts: [
                    ("a".to_string(), host(SelinuxMode::Enforcing)),
                    ("b".to_string(), host(SelinuxMode::Permissive)),
                    ("c".to_string(), host(SelinuxMode::Permissive)),
                    ("d".to_string(), HostSelinuxMode::default()),
                ]
                .into(),
            },
            ..Default::default()
        }),
        ..InspectionSnapshot::new()
    };
    let security = html_section(&html_of(&fleet), "security").to_string();
    assert!(
        security
            .contains("<dd>enforcing on 1 host, permissive on 2 hosts, not read on 1 host</dd>"),
        "{security}"
    );
}

const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");

/// The gate B host on its RHEL 10.3 base, its own SELinux settings
/// cleared, then `edit`ed.
fn gate_b_with(edit: impl FnOnce(&mut InspectionSnapshot)) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::load(&crate::own_base::own_base_json(GATE_B))
        .expect("the gate B fixture loads");
    let sel = snap.selinux.as_mut().expect("gate B has SELinux");
    sel.boolean_overrides.clear();
    sel.fcontext_rules.clear();
    sel.port_labels.clear();
    sel.custom_modules.clear();
    edit(&mut snap);
    snap
}

fn sel_of(snap: &mut InspectionSnapshot) -> &mut SelinuxSection {
    snap.selinux.as_mut().expect("a SELinux section")
}

fn base_of(snap: &mut InspectionSnapshot) -> &mut BaseSelinux {
    &mut snap.baseline.selinux
}

fn module(name: &str, cil: &str) -> LocalModule {
    LocalModule {
        name: ModuleName::try_from(name.to_string()).expect("a module name"),
        cil: cil.into(),
        redacted: false,
        aggregate: None,
    }
}

fn fcontext(spec: &str) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.into(),
        file_type: FcontextFileType::All,
        context: SelinuxContext {
            user: "system_u".into(),
            role: "object_r".into(),
            type_: "httpd_sys_content_t".into(),
            level: Some("s0".into()),
        },
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

fn equivalence(subject: &str, labeled_like: &str) -> FcontextRule {
    FcontextRule::Equivalence {
        subject: subject.into(),
        labeled_like: labeled_like.into(),
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

/// Each row kind of § 7.4 appears in the audit report exactly once for the
/// fixture that calls for it, and a fixture's row names its value.
#[test]
fn audit_selinux_row_kinds_once() {
    const HOST_CIL: &str = "(type myapp_t)\n";
    type Edit = Box<dyn FnOnce(&mut InspectionSnapshot)>;
    // (row kind, the row's text, the fixture's edit)
    let cases: Vec<(&str, String, Edit)> = vec![
        (
            "mode",
            "- **Mode:** enforcing".into(),
            Box::new(|_: &mut InspectionSnapshot| {}),
        ),
        (
            "running differs",
            "- **Running mode:** enforcing at scan time".into(),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).mode = SelinuxModes::Host(HostSelinuxMode {
                    configured: Some(SelinuxMode::Permissive),
                    running: Some(SelinuxMode::Enforcing),
                    ..Default::default()
                });
            }),
        ),
        (
            "mode not read",
            "- **Mode not read:**".into(),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).mode = SelinuxModes::Host(HostSelinuxMode::default());
            }),
        ),
        (
            "another policy type",
            format!("- **Policy type:** {} on the source host", md_code("mls")),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).mode = SelinuxModes::Host(HostSelinuxMode {
                    configured: Some(SelinuxMode::Enforcing),
                    policy_type: Some("mls".into()),
                    ..Default::default()
                });
            }),
        ),
        (
            "autorelabel left out",
            "- **Kernel argument left out:**".into(),
            Box::new(|snap: &mut InspectionSnapshot| {
                let kb = snap.kernel_boot.get_or_insert_with(Default::default);
                kb.cmdline.push_str(" autorelabel=1");
            }),
        ),
        (
            "base with no SELINUX= line",
            "- **Base mode not set:**".into(),
            Box::new(|snap: &mut InspectionSnapshot| base_of(snap).configured = None),
        ),
        (
            "base kernel arguments",
            format!("- **Base kernel arguments:** {}", md_code("enforcing=1")),
            Box::new(|snap: &mut InspectionSnapshot| {
                base_of(snap).kernel_args = vec!["enforcing=1".into()];
            }),
        ),
        (
            "base label rules",
            "- **Base file context rules:** this base has 1 local label rule(s)".into(),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).fcontext_rules = vec![fcontext("/opt/app(/.*)?")];
                base_of(snap)
                    .fcontext_rules
                    .push(fcontext("/opt/app(/.*)?"));
            }),
        ),
        (
            "equivalence hazard",
            format!(
                "- **Equivalence not added:** {}",
                md_code("/var/srv = /srv")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).fcontext_rules = vec![fcontext("/srv/www(/.*)?")];
                base_of(snap)
                    .fcontext_rules
                    .push(equivalence("/var/srv", "/opt"));
            }),
        ),
        (
            "label rule hazard",
            format!(
                "- **File context rule not added:** {}",
                md_code("/var/srv/www(/.*)?")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).fcontext_rules =
                    vec![fcontext("/srv/www(/.*)?"), fcontext("/var/srv/www(/.*)?")];
            }),
        ),
        (
            "base-held boolean",
            format!(
                "- **Boolean the base already sets:** {}",
                md_code("virt_use_nfs=on")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).boolean_overrides = vec![SelinuxBoolean {
                    name: "virt_use_nfs".into(),
                    value: true,
                }];
            }),
        ),
        (
            "base-held equivalence",
            format!(
                "- **Equivalence the base already has:** {}",
                md_code("/data = /srv")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).fcontext_rules = vec![equivalence("/data", "/srv")];
                base_of(snap)
                    .policy_equivalences
                    .insert("/data".into(), "/srv".into());
            }),
        ),
        (
            "base-held port",
            format!(
                "- **Port label the base already has:** {}",
                md_code("tcp 9000 http_port_t")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).port_labels = vec![SelinuxPortLabel {
                    protocol: "tcp".into(),
                    port: "9000".into(),
                    label_type: "http_port_t".into(),
                    disposition: Disposition::included(),
                    aggregate: None,
                }];
                base_of(snap).port_labels.insert(PortLabelKey {
                    protocol: "tcp".into(),
                    port: "9000".into(),
                    label_type: "http_port_t".into(),
                });
            }),
        ),
        (
            "base-held module",
            format!(
                "- **SELinux module the base already has:** {}",
                md_code("myapp")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).custom_modules = vec![module("myapp", HOST_CIL)];
                base_of(snap)
                    .modules
                    .insert("myapp".into(), BaseModule::Local(CilDigest::of(HOST_CIL)));
            }),
        ),
        (
            "module not carried: base has its own",
            format!(
                "- **SELinux module not carried:** {}; this base has its own module",
                md_code("myapp")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).custom_modules = vec![module("myapp", HOST_CIL)];
                base_of(snap).modules.insert(
                    "myapp".into(),
                    BaseModule::Local(CilDigest::of("(type other_t)\n")),
                );
            }),
        ),
        (
            "module not carried: base turned it off",
            format!(
                "- **SELinux module not carried:** {}; this base turned its own module",
                md_code("myapp")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).custom_modules = vec![module("myapp", HOST_CIL)];
                base_of(snap)
                    .modules
                    .insert("myapp".into(), BaseModule::Disabled);
            }),
        ),
        (
            "module not carried: redacted",
            format!(
                "- **SELinux module not carried:** {}; redaction changed its text",
                md_code("myapp")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                let mut redacted = module("myapp", HOST_CIL);
                redacted.redacted = true;
                sel_of(snap).custom_modules = vec![redacted];
            }),
        ),
        (
            "module not carried: fleet conflict",
            format!(
                "- **SELinux module not carried:** {}; the hosts hold different versions, one \
                 per group: {}; {}",
                md_code("myapp"),
                md_code("web-1, web-2"),
                md_code("db-3")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).module_conflicts = vec![SelinuxModuleConflict {
                    name: ModuleName::try_from("myapp".to_string()).expect("a module name"),
                    variants: vec![
                        ModuleVariant {
                            digest: CilDigest::of("(type a_t)\n"),
                            hosts: vec!["web-1".into(), "web-2".into()],
                            redacted: false,
                        },
                        ModuleVariant {
                            digest: CilDigest::of("(type b_t)\n"),
                            hosts: vec!["db-3".into()],
                            redacted: false,
                        },
                    ],
                }];
            }),
        ),
        (
            "carried module making a type permissive",
            format!(
                "- **SELinux module makes domains permissive:** {} also makes {} permissive",
                md_code("myperm"),
                md_code("sshd_t")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).custom_modules = vec![module("myperm", "(typepermissive sshd_t)")];
            }),
        ),
        (
            "carried module with unresolved permissive effects",
            format!(
                "- **SELinux module with nested typepermissive:** {}",
                md_code("healthd")
            ),
            Box::new(|snap: &mut InspectionSnapshot| {
                sel_of(snap).custom_modules = vec![module(
                    "healthd",
                    "(block healthd (type process) (typepermissive process))",
                )];
            }),
        ),
    ];
    let mut failures = Vec::new();
    for (kind, row, edit) in cases {
        let md = audit_of(&gate_b_with(edit));
        let found = md.lines().filter(|l| l.starts_with(row.as_str())).count();
        if found != 1 {
            failures.push(format!("{kind}: {found} rows starting {row:?}:\n{md}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
