//! Report labels and sentences come from the catalog.
//!
//! The HTML report and the audit markdown name every advisory by its
//! catalog label, show a full-shadow unit file as a carried file with the
//! `full_shadow` advisory (never as a synthesized services row), and give
//! each row's reason as its catalog sentence. No wire key is display text.

use inspectah_core::catalog;
use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::machine_state::CarriableMember;
use inspectah_core::types::rpm::{PackageEntry, RpmSection};
use inspectah_core::types::storage::{StorageSection, UnbackedVarAdvisory};
use inspectah_core::types::units::{
    CarriedUnit, PresetDefault, SystemdDropIn, UnitFragment, UnitName, UnitSection, UnitState,
    UnitStateChange, UnitSubject,
};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory, ShadowType};
use inspectah_pipeline::render::{audit, report};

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
            config(
                "/etc/hostname",
                Disposition::decided(false, Some(machine_state.clone())),
            ),
            config(
                "/etc/app.conf",
                Disposition::decided(true, Some(fleet_only.clone())),
            ),
        ],
    });
    snap.units = Some(UnitSection {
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

    // The audit gives the reason on every row it lists: the included
    // package and both unit rows.
    let md = audit_of(&snap);
    for (subject, sentence, key) in [
        ("mod_ssl", catalog::sentence(&context), "installed_with"),
        (
            "dnf-automatic.service",
            catalog::sentence(&name_reason),
            "runtime_updater",
        ),
        (
            "kdump.service",
            catalog::sentence(&lock),
            "incompatible_service",
        ),
    ] {
        let line = md
            .lines()
            .find(|line| line.starts_with(&format!("| {subject} |")))
            .unwrap_or_else(|| panic!("{subject} is an audit row: {md}"));
        assert!(line.contains(&sentence), "{subject}: {line}");
        assert!(!md.contains(key), "no wire key {key} in the audit");
    }
}
