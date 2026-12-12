//! Renderer smoke tests — verify each inspector's data reaches the correct
//! artifact consumers.
//!
//! These are SMOKE tests: they prove data REACHES the renderer, not that every
//! field is perfectly formatted. Each test builds a snapshot manually (no
//! inspector execution), calls the relevant renderer, and checks for key
//! markers in the output.
use inspectah_core::types::Disposition;
use inspectah_core::types::verified_upload::VerifiedUploads;

use inspectah_core::locale::{LocaleSettings, LocaleVariable};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::kernelboot::KernelBootSection;
// redaction types used indirectly via the redaction engine in test 8
use inspectah_core::types::storage::{CredentialRef, FstabEntry, StorageSection};
use inspectah_core::types::units::{
    SystemdDropIn, UnitInventoryEntry, UnitSection, UnitStateChange,
};
use inspectah_pipeline::render::{audit, configtree, containerfile, kickstart, report, secrets};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Helpers: snapshot builders
// ---------------------------------------------------------------------------

fn snapshot_with_services() -> InspectionSnapshot {
    use inspectah_core::types::units::{PresetDefault, UnitState};
    let mut snap = InspectionSnapshot::new();
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(
                test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap(),
            UnitStateChange::new(
                test_carried_unit("cups.service".to_owned().try_into().unwrap(), None),
                UnitState::Disabled,
                Some(PresetDefault::Enable),
            )
            .unwrap(),
        ],
        inventory: vec![
            UnitInventoryEntry {
                unit: "httpd.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Enabled,
                preset: None,
            },
            UnitInventoryEntry {
                unit: "cups.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Disabled,
                preset: None,
            },
        ],
        drop_ins: vec![SystemdDropIn {
            unit: "httpd.service".into(),
            path: "etc/systemd/system/httpd.service.d/override.conf".into(),
            content: "[Service]\nLimitNOFILE=65535\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    snap
}

fn snapshot_with_storage() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.storage = Some(StorageSection {
        fstab_entries: vec![
            FstabEntry {
                device: "/dev/sda1".into(),
                mount_point: "/boot".into(),
                fstype: "xfs".into(),
                options: "defaults".into(),
                ..Default::default()
            },
            FstabEntry {
                device: "//server/share".into(),
                mount_point: "/mnt/cifs".into(),
                fstype: "cifs".into(),
                options: "credentials=/etc/cifs-creds,uid=1000".into(),
                ..Default::default()
            },
        ],
        credential_refs: vec![CredentialRef {
            mount_point: "/mnt/backup".into(),
            credential_path: "/etc/backup-creds".into(),
            source: "fstab".into(),
        }],
        ..Default::default()
    });
    snap
}

fn snapshot_with_kernelboot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.kernel_boot = Some(KernelBootSection {
        cmdline: "quiet crashkernel=auto nosmt=force".into(),
        ..Default::default()
    });
    snap
}

fn snapshot_all_sections() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.units = snapshot_with_services().units;
    snap.storage = snapshot_with_storage().storage;
    snap.kernel_boot = snapshot_with_kernelboot().kernel_boot;
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/modules-load.d/br_netfilter.conf".into(),
            category: ConfigCategory::KernelModule,
            content: "br_netfilter\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });
    snap
}

// ---------------------------------------------------------------------------
// Test 1: services_in_containerfile
// Services section produces systemctl enable/disable commands in Containerfile.
// ---------------------------------------------------------------------------

#[test]
fn services_in_containerfile() {
    let snap = snapshot_with_services();
    let output = containerfile::render_containerfile(&snap, None, None);

    assert!(
        output.contains("systemctl enable") && output.contains("httpd.service"),
        "Containerfile must contain systemctl enable for httpd.service"
    );
    assert!(
        output.contains("systemctl disable") && output.contains("cups.service"),
        "Containerfile must contain systemctl disable for cups.service"
    );
    assert!(
        output.contains("Systemd Unit State"),
        "Containerfile must contain the Systemd Unit State section heading"
    );
}

// ---------------------------------------------------------------------------
// Test 2: services_dropins_in_config_tree
// Service-owned drop-in files go to drop-ins/ only — NOT config/.
// The services renderer owns these paths.
// ---------------------------------------------------------------------------

#[test]
fn services_dropins_in_config_tree() {
    let snap = snapshot_with_services();
    let dir = TempDir::new().unwrap();

    configtree::write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

    // Service-owned drop-in must NOT appear in config/ tree
    let config_path = dir
        .path()
        .join("config/etc/systemd/system/httpd.service.d/override.conf");
    assert!(
        !config_path.exists(),
        "service-owned drop-in must NOT be in config/ — services renderer owns it"
    );

    // Drop-in must appear in drop-ins/ directory
    let dropin_path = dir
        .path()
        .join("drop-ins/etc/systemd/system/httpd.service.d/override.conf");
    assert!(
        dropin_path.exists(),
        "drop-in must be written to drop-ins/ directory"
    );

    let content = std::fs::read_to_string(&dropin_path).unwrap();
    assert!(
        content.contains("LimitNOFILE=65535"),
        "drop-in content must match the snapshot data"
    );
}

// ---------------------------------------------------------------------------
// Test 3: storage_in_kickstart
// Storage fstab entries with NFS/CIFS produce directives in kickstart.
// ---------------------------------------------------------------------------

#[test]
fn storage_in_kickstart() {
    let snap = snapshot_with_storage();
    let ks = kickstart::render_kickstart(&snap);

    assert!(
        ks.contains("CIFS") || ks.contains("cifs"),
        "kickstart must mention CIFS remote mount from fstab"
    );
    assert!(
        ks.contains("//server/share"),
        "kickstart must reference the CIFS device"
    );
    assert!(
        ks.contains("/mnt/cifs"),
        "kickstart must reference the CIFS mount point"
    );
}

// ---------------------------------------------------------------------------
// Test 4: storage_not_in_containerfile
// Storage section does NOT inject content into Containerfile — storage is
// handled via kickstart, not baked into the image.
// ---------------------------------------------------------------------------

#[test]
fn storage_not_in_containerfile() {
    let snap = snapshot_with_storage();
    let output = containerfile::render_containerfile(&snap, None, None);

    // Storage devices and mount points must NOT appear in the Containerfile
    assert!(
        !output.contains("/dev/sda1"),
        "Containerfile must not contain storage device /dev/sda1"
    );
    assert!(
        !output.contains("//server/share"),
        "Containerfile must not contain storage device //server/share"
    );
    assert!(
        !output.contains("/mnt/cifs"),
        "Containerfile must not contain storage mount point"
    );
    // No storage-related section heading
    assert!(
        !output.contains("Storage"),
        "Containerfile must not contain a Storage section heading"
    );
}

// ---------------------------------------------------------------------------
// Test 5: kernelboot_containerfile_names_no_sysctl
// The kernel/boot section renders, and no sysctl key, value or file
// reaches the Containerfile: sysctl files are carried verbatim by the
// config tree, so a sysctl override in the snapshot writes no line.
// ---------------------------------------------------------------------------

#[test]
fn kernelboot_containerfile_names_no_sysctl() {
    let snap = snapshot_with_kernelboot();
    let output = containerfile::render_containerfile(&snap, None, None);

    assert!(
        output.contains("Kernel and Boot Configuration") || output.contains("Kernel Arguments"),
        "Containerfile must contain a kernel/boot section heading"
    );
    assert!(
        !output.contains("sysctl") && !output.contains("net.ipv4.ip_forward"),
        "no sysctl key or file reaches the Containerfile, got:\n{output}"
    );
}

// ---------------------------------------------------------------------------
// The host's locale: the kernel and boot section owns /etc/locale.conf and
// writes the host's settings when they differ from the base's.
// ---------------------------------------------------------------------------

/// A host whose `/etc/locale.conf` holds `host`, on a base whose holds
/// `base`.
fn snapshot_with_locale(host: &str, base: &str) -> InspectionSnapshot {
    let mut snap = snapshot_with_kernelboot();
    snap.kernel_boot.as_mut().unwrap().locale = Some(LocaleSettings::parse(host));
    snap.baseline = Some(inspectah_core::baseline::BaselineData {
        locale: LocaleSettings::parse(base),
        ..rhel_10_2_baseline()
    });
    snap
}

/// Each case: the host's file, the base's, and the lines the kernel and
/// boot section writes for the locale.
const LOCALE_CASES: &[(&str, &str, &str, &[&str])] = &[
    (
        "the host's LANG differs from the base's",
        "LANG=en_GB.UTF-8\n",
        "LANG=C.UTF-8\n",
        &[
            "# Locale",
            "RUN echo \"LANG=en_GB.UTF-8\" > /etc/locale.conf",
        ],
    ),
    (
        "the base sets no locale",
        "LANG=en_GB.UTF-8\n",
        "",
        &[
            "# Locale",
            "RUN echo \"LANG=en_GB.UTF-8\" > /etc/locale.conf",
        ],
    ),
    (
        "LC_* lines beside LANG are all carried",
        "LANG=en_GB.UTF-8\nLC_TIME=C.UTF-8\nLC_MEASUREMENT=en_US.UTF-8\n",
        "LANG=en_GB.UTF-8\n",
        &[
            "# Locale",
            "RUN printf '%s\\n' \"LANG=en_GB.UTF-8\" \"LC_TIME=C.UTF-8\" \
             \"LC_MEASUREMENT=en_US.UTF-8\" > /etc/locale.conf",
        ],
    ),
    (
        "the host matches the base",
        "LANG=\"C.UTF-8\"\n",
        "LANG=C.UTF-8\n",
        &[],
    ),
    (
        "the host's file sets nothing and the base sets a locale",
        "",
        "LANG=de_DE.UTF-8\n",
        &["# Locale", "RUN : > /etc/locale.conf"],
    ),
    (
        "an empty assignment sets nothing, as systemd reads it",
        "LANG=\n",
        "LANG=de_DE.UTF-8\n",
        &["# Locale", "RUN : > /etc/locale.conf"],
    ),
    ("neither sets a locale", "LANG=\n", "", &[]),
    (
        "an escaped value is refused, not read as the base's",
        "LANG=en_GB\\.UTF-8\n",
        "LANG=en_GB.UTF-8\n",
        &[
            "# Locale",
            r#"# FIXME: LANG is not a plain locale name, so it is not written to /etc/locale.conf; set it there by hand: "en_GB\\.UTF-8""#,
        ],
    ),
    (
        "an escaped value the base spells the same is still refused",
        "LANG=en_GB\\.UTF-8\n",
        "LANG=en_GB\\.UTF-8\n",
        &[
            "# Locale",
            r#"# FIXME: LANG is not a plain locale name, so it is not written to /etc/locale.conf; set it there by hand: "en_GB\\.UTF-8""#,
        ],
    ),
    (
        "a line continued with a backslash is refused",
        "LANG=en_GB.\\\nUTF-8\nLC_TIME=C.UTF-8\n",
        "",
        &[
            "# Locale",
            r#"# FIXME: LANG is not a plain locale name, so it is not written to /etc/locale.conf; set it there by hand: "en_GB.\\""#,
            "RUN echo \"LC_TIME=C.UTF-8\" > /etc/locale.conf",
        ],
    ),
];

#[test]
fn the_host_locale_is_written_when_it_differs_from_the_base() {
    let mut failures = Vec::new();
    for (case, host, base, expected) in LOCALE_CASES {
        let snap = snapshot_with_locale(host, base);
        let output = containerfile::render_containerfile(&snap, None, None);
        let lines: Vec<&str> = output.lines().collect();
        let written: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(i, line)| {
                line.contains("locale.conf")
                    || (**line == "# Locale"
                        && lines.get(i + 1).is_some_and(|n| n.contains("locale.conf")))
            })
            .map(|(_, line)| *line)
            .collect();
        if written != *expected {
            failures.push(format!("{case}: wrote {written:?}\n{output}"));
        }

        // The config tree never holds the file: the section writes it.
        let dir = TempDir::new().unwrap();
        configtree::write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        if dir.path().join("config/etc/locale.conf").exists() {
            failures.push(format!("{case}: the config tree stages etc/locale.conf"));
        }

        // The audit report lists the settings the image gets, and only
        // those.
        let md = audit::render_audit(&snap, &Default::default());
        let listed = md.contains("#### Locale");
        if listed == expected.is_empty() {
            failures.push(format!(
                "{case}: the audit lists the locale: {listed}\n{md}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// A host whose `/etc/locale.conf` could not be read writes nothing, even
/// on a base that sets a locale: unreadable is not empty.
#[test]
fn an_unreadable_host_locale_writes_nothing() {
    let mut snap = snapshot_with_locale("", "LANG=de_DE.UTF-8\n");
    snap.kernel_boot.as_mut().unwrap().locale = None;
    let output = containerfile::render_containerfile(&snap, None, None);
    assert!(!output.contains("locale.conf"), "{output}");
    let md = audit::render_audit(&snap, &Default::default());
    assert!(!md.contains("#### Locale"), "{md}");
}

/// A setting whose value is not a plain locale name is named in a FIXME
/// with its value escaped, on one line, and left out; the others are
/// still written. No active instruction holds the value.
#[test]
fn an_unsafe_locale_value_is_named_not_written() {
    let mut snap = snapshot_with_kernelboot();
    snap.kernel_boot.as_mut().unwrap().locale = Some(LocaleSettings::from_iter([
        (LocaleVariable::Lang, "en_GB.UTF-8".to_string()),
        (LocaleVariable::LcTime, "$(reboot)".to_string()),
        (LocaleVariable::LcPaper, "a4\nRUN reboot".to_string()),
    ]));
    let output = containerfile::render_containerfile(&snap, None, None);
    assert!(
        output.contains("RUN echo \"LANG=en_GB.UTF-8\" > /etc/locale.conf"),
        "{output}"
    );
    let active: Vec<&str> = output
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect();
    assert!(
        active.iter().all(|l| !l.contains("reboot")),
        "an active instruction holds a refused value:\n{output}"
    );
    for fixme in [
        r#"# FIXME: LC_TIME is not a plain locale name, so it is not written to /etc/locale.conf; set it there by hand: "$(reboot)""#,
        r#"# FIXME: LC_PAPER is not a plain locale name, so it is not written to /etc/locale.conf; set it there by hand: "a4\nRUN reboot""#,
    ] {
        assert!(output.lines().any(|l| l == fixme), "{fixme}\n{output}");
    }
}

/// The lines of the audit report's `#### Locale` subsection, its heading
/// through the line before the next heading.
fn audit_locale_lines(md: &str) -> Vec<&str> {
    let mut lines = md.lines().skip_while(|l| *l != "#### Locale");
    let Some(heading) = lines.next() else {
        return Vec::new();
    };
    std::iter::once(heading)
        .chain(lines.take_while(|l| !l.starts_with('#')))
        .filter(|l| !l.is_empty())
        .collect()
}

/// The audit report says what the Containerfile writes: the settings it
/// writes, each one it refuses as not carried with the reason, and a base
/// locale it removes.
#[test]
fn the_audit_reports_the_locale_the_containerfile_writes() {
    let refused = "- **Locale setting not carried:** `LC_TIME=$(reboot)`; its value is not \
                   a plain locale name, so the Containerfile does not write it";
    let cases: [(&str, &str, &str, &[&str]); 3] = [
        (
            "partly refused",
            "LANG=en_GB.UTF-8\nLC_TIME=$(reboot)\n",
            "",
            &["#### Locale", "`LANG=en_GB.UTF-8`", refused],
        ),
        (
            "wholly refused",
            "LC_TIME=$(reboot)\n",
            "LANG=de_DE.UTF-8\n",
            &["#### Locale", refused],
        ),
        (
            "the base's locale is removed",
            "",
            "LANG=de_DE.UTF-8\n",
            &[
                "#### Locale",
                "- **Base locale removed:** `LANG=de_DE.UTF-8`; the host sets no locale, so \
                 the Containerfile empties /etc/locale.conf",
            ],
        ),
    ];
    let mut failures = Vec::new();
    for (case, host, base, expected) in cases {
        let snap = snapshot_with_locale(host, base);
        let md = audit::render_audit(&snap, &Default::default());
        let got = audit_locale_lines(&md);
        if got != expected {
            failures.push(format!("{case}: {got:#?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// ---------------------------------------------------------------------------
// The host's timezone: the kernel and boot section links /etc/localtime to
// the host's zone when it is not the base's UTC.
// ---------------------------------------------------------------------------

/// A host whose `timedatectl` reports `zone`.
fn snapshot_with_timezone(zone: Option<&str>) -> InspectionSnapshot {
    let mut snap = snapshot_with_kernelboot();
    snap.kernel_boot.as_mut().unwrap().timezone = zone.map(str::to_string);
    snap
}

/// Each case: the host's zone, and the lines the kernel and boot section
/// writes for it.
const TIMEZONE_CASES: &[(Option<&str>, &[&str])] = &[
    (
        Some("America/New_York"),
        &[
            "# Timezone",
            "RUN ln -sf ../usr/share/zoneinfo/America/New_York /etc/localtime",
        ],
    ),
    (Some("UTC"), &[]),
    (Some("Etc/UTC"), &[]),
    (None, &[]),
    (
        Some("../../etc/shadow"),
        &[
            "# Timezone",
            r#"# FIXME: the host's timezone is not a plain zone name, so /etc/localtime is not set; link it to the zone under /usr/share/zoneinfo by hand: "../../etc/shadow""#,
        ],
    ),
];

#[test]
fn the_host_timezone_is_linked_when_it_is_not_utc() {
    let mut failures = Vec::new();
    for (zone, expected) in TIMEZONE_CASES {
        let snap = snapshot_with_timezone(*zone);
        let output = containerfile::render_containerfile(&snap, None, None);
        let lines: Vec<&str> = output.lines().collect();
        let written: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(i, line)| {
                line.contains("localtime")
                    || (**line == "# Timezone"
                        && lines.get(i + 1).is_some_and(|n| n.contains("localtime")))
            })
            .map(|(_, line)| *line)
            .collect();
        if written != *expected {
            failures.push(format!("{zone:?}: wrote {written:?}\n{output}"));
        }

        // The audit report names the zone the image gets, and only then.
        let md = audit::render_audit(&snap, &Default::default());
        let listed = md.contains("#### Timezone");
        if listed == expected.is_empty() {
            failures.push(format!(
                "{zone:?}: the audit lists the timezone: {listed}\n{md}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// The audit report says what the Containerfile does with the zone.
#[test]
fn the_audit_reports_the_timezone_the_containerfile_sets() {
    let cases: [(&str, &[&str]); 2] = [
        ("America/New_York", &["#### Timezone", "`America/New_York`"]),
        (
            "Europe/$(id)",
            &[
                "#### Timezone",
                "- **Timezone not carried:** `Europe/$(id)`; it is not a plain zone name, so \
                 the Containerfile does not set /etc/localtime",
            ],
        ),
    ];
    let mut failures = Vec::new();
    for (zone, expected) in cases {
        let md = audit::render_audit(&snapshot_with_timezone(Some(zone)), &Default::default());
        let mut lines = md.lines().skip_while(|l| *l != "#### Timezone");
        let got: Vec<&str> = lines
            .next()
            .into_iter()
            .chain(lines.take_while(|l| !l.starts_with('#')))
            .filter(|l| !l.is_empty())
            .collect();
        if got != expected {
            failures.push(format!("{zone}: {got:#?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// ---------------------------------------------------------------------------
// Test 6: kernelboot_configs_in_config_tree
// The kernel/boot config files materialize in the config tree on their
// own decision, and the kernel/boot section contributes the kargs
// drop-in. The earlier form of this test drove the three directories
// off `KernelBootSection` lists, which the export wrote on a path rule
// with no decision behind it.
// ---------------------------------------------------------------------------

#[test]
fn kernelboot_configs_in_config_tree() {
    let mut snap = snapshot_with_kernelboot();
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/modules-load.d/br_netfilter.conf".into(),
                category: ConfigCategory::KernelModule,
                content: "br_netfilter\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/modprobe.d/blacklist-nouveau.conf".into(),
                category: ConfigCategory::KernelModule,
                content: "blacklist nouveau\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/dracut.conf.d/lvm.conf".into(),
                category: ConfigCategory::Initramfs,
                content: "add_dracutmodules+=\" lvm \"\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
    });
    let dir = TempDir::new().unwrap();

    configtree::write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

    // modules-load.d
    let modules_path = dir
        .path()
        .join("config/etc/modules-load.d/br_netfilter.conf");
    assert!(
        modules_path.exists(),
        "modules-load.d file must be materialized in config tree"
    );
    let content = std::fs::read_to_string(&modules_path).unwrap();
    assert!(
        content.contains("br_netfilter"),
        "modules-load.d content must match snapshot data"
    );

    // modprobe.d
    let modprobe_path = dir
        .path()
        .join("config/etc/modprobe.d/blacklist-nouveau.conf");
    assert!(
        modprobe_path.exists(),
        "modprobe.d file must be materialized in config tree"
    );
    let content = std::fs::read_to_string(&modprobe_path).unwrap();
    assert!(
        content.contains("blacklist nouveau"),
        "modprobe.d content must match snapshot data"
    );

    // dracut.conf.d
    let dracut_path = dir.path().join("config/etc/dracut.conf.d/lvm.conf");
    assert!(
        dracut_path.exists(),
        "dracut.conf.d file must be materialized in config tree"
    );

    // kargs.d (from cmdline with nosmt=force, an operator karg)
    let kargs_path = dir
        .path()
        .join("config/usr/lib/bootc/kargs.d/inspectah-migrated.toml");
    assert!(
        kargs_path.exists(),
        "kargs.d toml must be materialized for operator kernel arguments"
    );
    let kargs_content = std::fs::read_to_string(&kargs_path).unwrap();
    assert!(
        kargs_content.contains("nosmt=force"),
        "kargs.d toml must contain the operator kernel argument"
    );
}

// ---------------------------------------------------------------------------
// Test 7: all_sections_in_audit_report
// Audit report includes headings/content for all three new inspector surfaces.
// ---------------------------------------------------------------------------

#[test]
fn all_sections_in_audit_report() {
    let snap = snapshot_all_sections();
    let md = audit::render_audit(&snap, &Default::default());

    // Services state changes appear
    assert!(
        md.contains("### Unit State Changes"),
        "audit report must contain the Unit State Changes heading"
    );
    assert!(
        md.contains("httpd.service"),
        "audit report must list the httpd.service state change"
    );

    // Storage section appears with fstab and credential data
    assert!(
        md.contains("## Storage"),
        "audit report must contain Storage heading"
    );
    assert!(
        md.contains("Fstab Entries"),
        "audit report must contain Fstab Entries sub-heading"
    );
    assert!(
        md.contains("/dev/sda1"),
        "audit report must list fstab device /dev/sda1"
    );
    assert!(
        md.contains("//server/share"),
        "audit report must list CIFS device"
    );
    assert!(
        md.contains("Credential References"),
        "audit report must contain Credential References sub-heading"
    );
    assert!(
        md.contains("/etc/backup-creds"),
        "audit report must list credential path"
    );

    // Kernel & Boot section appears with the sysctl explanation; the
    // legacy per-key overrides table is gone.
    assert!(
        md.contains("## Kernel & Boot"),
        "audit report must contain Kernel & Boot heading"
    );
    assert!(
        md.contains("#### Sysctl\n"),
        "audit report must contain the Sysctl sub-heading"
    );
    assert!(
        !md.contains("Sysctl Overrides") && !md.contains("net.ipv4.ip_forward"),
        "the legacy sysctl overrides table is not rendered, got:\n{md}"
    );
    // The kernel config files are listed by the config section, under
    // the category the walker gave them, not by a second Kernel & Boot
    // list of the same files.
    assert!(
        md.contains("Unowned Config Files"),
        "audit report must contain Unowned Config Files sub-heading"
    );
    assert!(
        md.contains("`/etc/modules-load.d/br_netfilter.conf` (kernel_module)"),
        "the kernel module config is listed with its category, got:\n{md}"
    );
    assert!(
        md.contains("Kernel Command Line"),
        "audit report must contain Kernel Command Line sub-heading"
    );

    // Verify the report renders successfully with all sections populated
    assert!(
        md.contains("# Audit Report"),
        "audit report must contain the top-level heading"
    );
}

// ---------------------------------------------------------------------------
// Test 7b: all_sections_in_html_report
// HTML report includes storage and kernelboot sections.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Test 8: credential_refs_in_secrets_review
// Storage credential refs and services drop-in secrets produce findings
// in the secrets review after redaction.
// ---------------------------------------------------------------------------

#[test]
fn credential_refs_in_secrets_review() {
    let mut snap = snapshot_all_sections();

    // Plant secrets that the redaction engine will detect:
    // 1. Drop-in with a password environment variable
    snap.units = Some(UnitSection {
        drop_ins: vec![SystemdDropIn {
            unit: "myapp.service".into(),
            path: "etc/systemd/system/myapp.service.d/override.conf".into(),
            content: "[Service]\nEnvironment=DB_PASSWORD=supersecret\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    // 2. Storage with credential mount option
    snap.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "//server/share".into(),
            mount_point: "/mnt/cifs".into(),
            fstype: "cifs".into(),
            options: "credentials=/etc/cifs-creds,uid=1000".into(),
            ..Default::default()
        }],
        credential_refs: vec![CredentialRef {
            mount_point: "/mnt/backup".into(),
            credential_path: "/etc/backup-creds".into(),
            source: "fstab".into(),
        }],
        ..Default::default()
    });

    // Run redaction to populate snap.redactions
    inspectah_pipeline::redaction::engine::redact(
        &mut snap,
        &inspectah_pipeline::redaction::engine::RedactOptions::default(),
    );

    // Now render the secrets review
    let md = secrets::render_secrets_review(&snap);

    assert!(
        md.contains("# Secrets Review"),
        "secrets review must contain top-level heading"
    );
    // Must NOT say "No redactions recorded" — we planted secrets
    assert!(
        !md.contains("No redactions recorded"),
        "secrets review must report findings, not 'No redactions recorded'"
    );
    // Check that findings reference our planted sources
    assert!(
        md.contains("myapp.service") || md.contains("DB_PASSWORD"),
        "secrets review must reference the drop-in secret finding"
    );
}

// ---------------------------------------------------------------------------
// Test 9: render_all produces consistent artifacts with all sections
// Integration check: render_all with all three sections populates all 8
// artifacts without errors.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// SELinux file context rules — the policy `RUN` (SELinux mode and policy
// spec § 7.2)
//
// These are not smoke tests. The written commands are the whole of the
// decision the renderer makes about the target system, so every one of them
// is compared whole against the command a person would write, never by
// substring.
// ---------------------------------------------------------------------------

use crate::selinux_support as sel;
use inspectah_core::types::selinux::{FcontextFileType, FcontextSource};

/// The section for the host's own rule, quoted whole: the local policy
/// paragraph, the `/srv` sentence, then one `RUN` holding the render's
/// `/srv` equivalence, the rule and the pre-existing `ssh_port_t` port
/// label.
const AFTER_TEXT: &str = r#"# SELinux settings from the source host that this base does not already
# have, in one RUN: every RUN that changes the policy stores a full copy of
# it. bootc labels the image's files when it pulls the image, so nothing
# here runs restorecon. Data you restore into /var keeps the labels it
# arrived with; run restorecon -R on it.
# /srv is a link to /var/srv on this base; the equivalence makes /srv rules
# apply there.
RUN semanage fcontext -a -e /srv /var/srv \
 && semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?' \
 && semanage port -a -t ssh_port_t -p tcp 2222"#;

const HTTPD_TYPE: &str = "httpd_sys_content_t";
const HTTPD_ARGS: &str = "-t httpd_sys_content_t";
const SRV_EQUIVALENCE: &str = "semanage fcontext -a -e /srv /var/srv";

/// A spec as the shell reads it in a label command: quoted, since every
/// spec here holds a byte the shell would read.
fn quoted(spec: &str) -> String {
    format!("'{spec}'")
}

/// The host rule's snapshot, on a base whose `/srv` links to `/var/srv`.
fn host_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    sel::on_srv_base(sel::snapshot(
        vec![sel::label(
            "/srv/www(/.*)?",
            FcontextFileType::All,
            HTTPD_TYPE,
        )],
        FcontextSource::PolicyStore,
        vec![sel::port_label("ssh_port_t", "tcp", "2222")],
    ))
}

/// The section exactly as the Containerfile carries it.
fn containerfile_block_text(snap: &inspectah_core::snapshot::InspectionSnapshot) -> String {
    let output = containerfile::render_containerfile(snap, None, None);
    sel::selinux_block(&output).join("\n")
}

fn rendered_runs(snap: &inspectah_core::snapshot::InspectionSnapshot) -> Vec<String> {
    sel::block_commands(snap)
}

#[test]
fn selinux_block_renders_the_spec_after_text() {
    assert_eq!(containerfile_block_text(&host_snapshot()), AFTER_TEXT);
}

#[test]
fn selinux_two_rules_render_two_commands_in_collected_order() {
    let snap = sel::snapshot_rules(vec![
        sel::label("/opt/alpha(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label("/opt/beta(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    assert_eq!(
        rendered_runs(&snap),
        vec![
            sel::label_command(&quoted("/opt/alpha(/.*)?"), HTTPD_ARGS),
            sel::label_command(&quoted("/opt/beta(/.*)?"), HTTPD_ARGS),
        ]
    );
}

#[test]
fn selinux_directory_rule_carries_f_d() {
    let snap = sel::snapshot_rules(vec![sel::label(
        "/opt/dir(/.*)?",
        FcontextFileType::Directory,
        HTTPD_TYPE,
    )]);
    assert_eq!(
        rendered_runs(&snap),
        vec![sel::label_command(
            &quoted("/opt/dir(/.*)?"),
            "-f d -t httpd_sys_content_t"
        )]
    );
}

#[test]
fn selinux_unlabel_renders_none() {
    let snap = sel::snapshot_rules(vec![sel::unlabel("/opt/none(/.*)?", FcontextFileType::All)]);
    assert_eq!(
        rendered_runs(&snap),
        vec![sel::label_command(
            &quoted("/opt/none(/.*)?"),
            "-t '<<none>>'"
        )]
    );
}

/// The only reachable pattern where `-f` meets a `-t` that did not come from
/// a context: `Unlabel` carries no context field at all, so `-t '<<none>>'` is
/// a literal.
#[test]
fn selinux_unlabel_with_a_file_type_carries_both_flags() {
    let spec = "/opt/none(/.*)?";
    let snap = sel::snapshot_rules(vec![sel::unlabel(spec, FcontextFileType::Directory)]);
    assert_eq!(
        rendered_runs(&snap),
        vec![sel::label_command(&quoted(spec), "-f d -t '<<none>>'")]
    );
}

/// `-r` is suppressed for `None` and for `Some("s0")` alike. Every other
/// fixture in this file uses `Some(..)`, so `None` is a branch nothing else
/// reaches.
#[test]
fn selinux_level_none_suppresses_the_range_flag() {
    let spec = "/opt/level(/.*)?";
    let cases: &[(&str, Option<&str>, &str)] = &[
        ("level None", None, "-t httpd_sys_content_t"),
        ("level s0", Some("s0"), "-t httpd_sys_content_t"),
        // Paired positive, in this test rather than another, so the two
        // suppressions above are read against a case that does write `-r`.
        (
            "level s0-s0:c0",
            Some("s0-s0:c0"),
            "-r s0-s0:c0 -t httpd_sys_content_t",
        ),
    ];
    for (case, level, args) in cases {
        let snap = sel::snapshot_rules(vec![sel::label_with(
            spec,
            FcontextFileType::All,
            inspectah_core::types::selinux::SelinuxContext {
                user: "system_u".into(),
                role: "object_r".into(),
                type_: HTTPD_TYPE.into(),
                level: level.map(|l| l.to_string()),
            },
        )]);
        assert_eq!(
            rendered_runs(&snap),
            vec![sel::label_command(&quoted(spec), args)],
            "{case}"
        );
    }
}

/// `-f`, `-r`, `-s`, `-t`, in that order. No spec section fixes the order;
/// it is recorded at `sel::FLAG_ORDER`.
#[test]
fn selinux_optional_context_flags_render_in_canonical_order() {
    let cases: &[(&str, &str, &str, FcontextFileType, &str)] = &[
        // case, user, level, file type, expected args
        (
            "non-default user",
            "user_u",
            "s0",
            FcontextFileType::All,
            "-s user_u -t httpd_sys_content_t",
        ),
        (
            "non-default level",
            "system_u",
            "s0-s0:c0",
            FcontextFileType::All,
            "-r s0-s0:c0 -t httpd_sys_content_t",
        ),
        (
            "all four flags",
            "user_u",
            "s0-s0:c0",
            FcontextFileType::Directory,
            "-f d -r s0-s0:c0 -s user_u -t httpd_sys_content_t",
        ),
    ];

    for (case, user, level, file_type, args) in cases {
        let spec = "/opt/flags(/.*)?";
        let snap = sel::snapshot_rules(vec![sel::label_with(
            spec,
            *file_type,
            inspectah_core::types::selinux::SelinuxContext {
                user: (*user).into(),
                role: "object_r".into(),
                type_: HTTPD_TYPE.into(),
                level: Some((*level).into()),
            },
        )]);
        assert_eq!(
            rendered_runs(&snap),
            vec![sel::label_command(&quoted(spec), args)],
            "{case}"
        );
    }

    // The order itself, stated once rather than inferred from the strings
    // above: every flag the all-four case carries appears in FLAG_ORDER order.
    let all_four = "-f d -r s0-s0:c0 -s user_u -t httpd_sys_content_t";
    let positions: Vec<usize> = sel::FLAG_ORDER
        .iter()
        .map(|flag| {
            all_four
                .find(&format!("{flag} "))
                .unwrap_or_else(|| panic!("{flag} missing from the all-four argument list"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "the all-four argument list does not follow FLAG_ORDER: {positions:?}"
    );
}

#[test]
fn selinux_no_restorecon_outside_the_comment_sentence() {
    let block = containerfile_block_text(&host_snapshot());
    assert!(
        block.contains("run restorecon -R on it."),
        "the section must keep the sentence about data restored into /var"
    );
    for line in block.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        assert!(
            !line.contains("restorecon"),
            "restorecon outside a comment line: {line:?}"
        );
    }
}

#[test]
fn selinux_no_line_contains_dash_m_dash_e() {
    // `-m -e` is the form semanage has no handler for; an equivalence is
    // only ever added.
    let snap = sel::on_srv_base(sel::snapshot_rules(vec![
        sel::equivalence("/home1", "/home"),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]));
    let block = containerfile_block_text(&snap);
    assert!(
        block.contains("-a -e"),
        "the fixture must render at least one equivalence, or the ban below is vacuous"
    );
    assert!(
        !block.contains("-m -e"),
        "the section writes `-m -e`:\n{block}"
    );
}

#[test]
fn selinux_equivalence_appears_once_for_two_srv_rules_and_never_for_opt() {
    let srv = sel::on_srv_base(sel::snapshot_rules(vec![
        sel::label("/srv/alpha(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label("/srv/beta(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]));
    assert_eq!(
        rendered_runs(&srv),
        vec![
            SRV_EQUIVALENCE.to_string(),
            sel::label_command(&quoted("/srv/alpha(/.*)?"), HTTPD_ARGS),
            sel::label_command(&quoted("/srv/beta(/.*)?"), HTTPD_ARGS),
        ]
    );

    let opt = sel::on_srv_base(sel::snapshot_rules(vec![sel::label(
        "/opt/alpha(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert_eq!(
        rendered_runs(&opt),
        vec![sel::label_command(&quoted("/opt/alpha(/.*)?"), HTTPD_ARGS)]
    );
}

/// A host that maps `/var/srv` itself decides it: the render adds no
/// equivalence of its own, whatever the host's target.
#[test]
fn selinux_a_host_var_srv_equivalence_replaces_the_renders_own() {
    for target in ["/srv", "/mnt/data"] {
        let snap = sel::on_srv_base(sel::snapshot_rules(vec![
            sel::equivalence("/var/srv", target),
            sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        ]));
        assert_eq!(
            rendered_runs(&snap),
            vec![
                sel::equivalence_command("/var/srv", target),
                sel::label_command(&quoted("/srv/www(/.*)?"), HTTPD_ARGS),
            ],
            "{target}"
        );
        assert!(
            !containerfile_block_text(&snap).contains("# /srv is a link to /var/srv"),
            "{target}: the /srv sentence is for the render's own equivalence"
        );
    }
}

#[test]
fn selinux_semanage_list_renders_the_order_caveat_and_policy_store_does_not() {
    let rules = || {
        vec![sel::label(
            "/opt/a(/.*)?",
            FcontextFileType::All,
            HTTPD_TYPE,
        )]
    };

    let listed = sel::snapshot(rules(), FcontextSource::SemanageList, Vec::new());
    let block = containerfile_block_text(&listed);
    let note_at = block
        .lines()
        .position(|l| l == sel::SEMANAGE_LIST_NOTE)
        .unwrap_or_else(|| panic!("a SemanageList snapshot must carry the caveat:\n{block}"));
    let run_at = block
        .lines()
        .position(|l| l.starts_with("RUN "))
        .unwrap_or_else(|| panic!("no rule rendered in:\n{block}"));
    assert!(
        note_at < run_at,
        "the caveat must precede the RUN:\n{block}"
    );

    let stored = sel::snapshot(rules(), FcontextSource::PolicyStore, Vec::new());
    let stored_block = containerfile_block_text(&stored);
    assert!(
        !stored_block.contains("# NOTE:"),
        "a PolicyStore snapshot must carry no order caveat:\n{stored_block}"
    );
}

// --- Operand validation: one case per forbidden byte per operand kind -------

/// The three bytes single quotes do not make inert (§ 3.1 rule 4). Named so
/// the three cases below read as one rule.
const UNQUOTABLE_BYTES: &[(&str, &str)] = &[("apostrophe", "'"), ("newline", "\n"), ("nul", "\0")];

#[test]
fn selinux_unquotable_bytes_reject_every_operand_kind() {
    for (name, byte) in UNQUOTABLE_BYTES {
        let spec = format!("/tmp/a{byte}b");

        assert_rejected(
            &sel::snapshot_rules(vec![sel::label(&spec, FcontextFileType::All, HTTPD_TYPE)]),
            &spec,
            &format!("label spec with {name}"),
        );
        assert_rejected(
            &sel::snapshot_rules(vec![sel::equivalence(&spec, "/srv")]),
            &spec,
            &format!("equivalence subject with {name}"),
        );
        assert_rejected(
            &sel::snapshot_rules(vec![sel::equivalence("/var/other", &spec)]),
            &spec,
            &format!("equivalence labeled_like with {name}"),
        );
    }
}

#[test]
fn selinux_spec_without_a_leading_slash_is_rejected() {
    // `semanage fcontext -a --help` answers with usage text and exits 0, so a
    // spec that is not a path would skip its rule silently (§ 3.1 rule 4).
    assert_rejected(
        &sel::snapshot_rules(vec![sel::label(
            "--help",
            FcontextFileType::All,
            HTTPD_TYPE,
        )]),
        "--help",
        "a spec with no leading slash",
    );
}

/// A rejected rule renders its one-line FIXME and no command of any kind.
fn assert_rejected(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
    offending: &str,
    case: &str,
) {
    let block = containerfile_block_text(snap);
    let expected = sel::fcontext_fixme(offending);
    assert!(
        block.lines().any(|l| l.starts_with(&expected)),
        "{case}: the FIXME is missing.\nexpected a line starting:\n{expected}\ngot:\n{block}"
    );
    for command in sel::block_commands(snap) {
        assert!(
            !command.contains("semanage fcontext"),
            "{case}: a rejected rule rendered a command:\n{command}"
        );
    }
}

#[test]
fn selinux_shell_looking_operands_reach_only_comment_lines() {
    let snap = sel::snapshot_rules(vec![
        sel::equivalence("/tmp/$(id)", "/tmp"),
        sel::equivalence("/srv;rm -rf /", "/srv"),
    ]);
    let block = containerfile_block_text(&snap);
    // Both operands fail § 3.1 rule 4 for an equivalence — `(`/`)` on the
    // first, whitespace on the second — so each must reach the Containerfile
    // through the FIXME and nothing else.
    for operand in ["/tmp/$(id)", "/srv;rm -rf /"] {
        assert_rejected(&snap, operand, operand);
    }
    for operand in ["/tmp/$(id)", "/srv;rm -rf /"] {
        let carriers: Vec<&str> = block.lines().filter(|l| l.contains(operand)).collect();
        assert!(
            !carriers.is_empty(),
            "the section must report {operand:?} somewhere:\n{block}"
        );
        for line in carriers {
            assert!(
                line.trim_start().starts_with('#'),
                "{operand:?} reached a non-comment line: {line:?}"
            );
        }
    }
}

// --- semanage on the main install line ------------------------------------
//
// None of these fixtures has a baseline, so the base may lack
// `policycoreutils-python-utils` and the main install `RUN` names it whenever
// the `RUN` writes a `semanage` command. `selinux_install_line_test.rs` covers
// a base that has it and one that lacks it.

#[test]
fn selinux_semanage_installed_for_an_fcontext_rule_alone() {
    let snap = sel::snapshot_rules(vec![sel::label(
        "/opt/a(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    assert_semanage_installed(&snap, "RUN semanage fcontext -a");
}

#[test]
fn selinux_semanage_installed_for_a_port_label_alone() {
    let snap = sel::snapshot(
        Vec::new(),
        FcontextSource::PolicyStore,
        vec![sel::port_label("ssh_port_t", "tcp", "2222")],
    );
    assert_semanage_installed(&snap, "RUN semanage port -a");
}

/// A port label excluded in refine renders neither its `semanage port` line
/// nor the install of `semanage` for it. The included case is the paired
/// positive, and the mixed case keeps the install for the label that still
/// renders.
#[test]
fn selinux_port_label_disposition_gates_the_line_and_the_install() {
    let excluded_label = || {
        let mut pl = sel::port_label("http_port_t", "tcp", "8443");
        pl.disposition = Disposition::excluded();
        pl
    };
    let render = |ports| {
        containerfile::render_containerfile(
            &sel::snapshot(Vec::new(), FcontextSource::PolicyStore, ports),
            None,
            None,
        )
    };
    const EXCLUDED_LINE: &str = "semanage port -a -t http_port_t -p tcp 8443";
    const INCLUDED_LINE: &str = "RUN semanage port -a -t ssh_port_t -p tcp 2222";

    // Included: the line and the install both render.
    let included = render(vec![sel::port_label("ssh_port_t", "tcp", "2222")]);
    assert!(included.contains(INCLUDED_LINE), "{included}");
    assert!(included.contains(sel::SEMANAGE_PACKAGE), "{included}");

    // Excluded alone: no port line, no install.
    let excluded = render(vec![excluded_label()]);
    assert!(
        !excluded.contains("semanage port"),
        "an excluded port label rendered its command:\n{excluded}"
    );
    assert!(
        !excluded.contains(sel::SEMANAGE_PACKAGE),
        "an excluded port label pulled in the install:\n{excluded}"
    );

    // Mixed: the included label renders with its install; the excluded one
    // does not.
    let mixed = render(vec![
        sel::port_label("ssh_port_t", "tcp", "2222"),
        excluded_label(),
    ]);
    assert!(mixed.contains(INCLUDED_LINE), "{mixed}");
    assert!(
        !mixed.contains(EXCLUDED_LINE),
        "the excluded label rendered beside the included one:\n{mixed}"
    );
    assert_semanage_installed(
        &sel::snapshot(
            Vec::new(),
            FcontextSource::PolicyStore,
            vec![
                sel::port_label("ssh_port_t", "tcp", "2222"),
                excluded_label(),
            ],
        ),
        "RUN semanage port -a",
    );
}

/// A port label renders as `semanage port` only when its type, protocol and
/// port are ones semanage takes: a type of SELinux identifier characters,
/// `tcp` or `udp`, and a port or ascending range within 1..=65535. Anything
/// else takes the FIXME path and, being the only label, installs nothing.
#[test]
fn selinux_port_label_operands_are_validated_before_rendering() {
    const FIXME_PREFIX: &str = "# FIXME: port label";
    // (type, protocol, port, renders)
    let cases: &[(&str, &str, &str, bool)] = &[
        ("http_port_t", "tcp", "8080", true),
        ("http_port_t", "udp", "1", true),
        ("http_port_t", "tcp", "65535", true),
        ("http_port_t", "tcp", "9000-9010", true),
        ("http_port_t", "tcp", "8080-8080", true),
        ("http_port_t", "tcp", "abc", false),
        ("http_port_t", "tcp", "0", false),
        ("http_port_t", "tcp", "70000", false),
        ("http_port_t", "tcp", "65536", false),
        ("http_port_t", "tcp", "9000-8000", false),
        ("http_port_t", "tcp", "0-80", false),
        ("http_port_t", "tcp", "8080-70000", false),
        ("http_port_t", "tcp", "+80", false),
        ("http_port_t", "tcp", "80-", false),
        ("http_port_t", "tcp", "", false),
        ("http_port_t", "bogus", "8080", false),
        ("http_port_t", "TCP", "8080", false),
        ("http*", "tcp", "8080", false),
        ("http_port_t,x", "tcp", "8080", false),
    ];
    let mut failures = Vec::new();
    for &(label_type, protocol, port, renders) in cases {
        let out = containerfile::render_containerfile(
            &sel::snapshot(
                Vec::new(),
                FcontextSource::PolicyStore,
                vec![sel::port_label(label_type, protocol, port)],
            ),
            None,
            None,
        );
        let command = format!("RUN semanage port -a -t {label_type} -p {protocol} {port}");
        let has_command = out
            .lines()
            .any(|l| !l.starts_with('#') && l.contains("semanage port"));
        let has_fixme = out.lines().any(|l| l.starts_with(FIXME_PREFIX));
        let has_install = out.contains(sel::SEMANAGE_PACKAGE);
        let ok = if renders {
            out.contains(&command) && !has_fixme && has_install
        } else {
            has_fixme && !has_command && !has_install
        };
        if !ok {
            failures.push(format!(
                "({label_type:?}, {protocol:?}, {port:?}) expected renders={renders}: \
                 command={has_command} fixme={has_fixme} install={has_install}\n{out}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// A rejected label beside a valid one, in either order and with no
/// fcontext rule: the valid label renders its command after exactly one
/// install, the rejected one renders its FIXME and no command.
#[test]
fn selinux_mixed_valid_and_rejected_port_labels_render_each_on_its_own_path() {
    const VALID: &str = "RUN semanage port -a -t ssh_port_t -p tcp 2222";
    const REJECTED_FIXME: &str = "# FIXME: port label is not one semanage port takes, skipped: \
                                  \"http_port_t\" \"bogus\" \"8080\"";
    let valid = || sel::port_label("ssh_port_t", "tcp", "2222");
    let rejected = || sel::port_label("http_port_t", "bogus", "8080");
    for (what, labels) in [
        ("[rejected, valid]", vec![rejected(), valid()]),
        ("[valid, rejected]", vec![valid(), rejected()]),
    ] {
        let snap = sel::snapshot(Vec::new(), FcontextSource::PolicyStore, labels);
        let out = containerfile::render_containerfile(&snap, None, None);
        assert!(
            out.lines().any(|l| l == VALID),
            "{what}: valid command:\n{out}"
        );
        assert!(
            out.lines().any(|l| l == REJECTED_FIXME),
            "{what}: rejected label's FIXME:\n{out}"
        );
        assert!(
            !out.lines()
                .any(|l| !l.starts_with('#') && l.contains("http_port_t")),
            "{what}: no command for the rejected label:\n{out}"
        );
        assert_semanage_installed(&snap, VALID);
    }
}

#[test]
fn selinux_semanage_not_installed_without_rules_or_port_labels() {
    // A section that renders for FIPS alone, with no rule and no port label.
    let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
    snap.selinux = Some(inspectah_core::types::selinux::SelinuxSection {
        fips_mode: Some(true),
        ..Default::default()
    });
    let output = containerfile::render_containerfile(&snap, None, None);

    // Paired positive: the same renderer, on a fixture that does carry a
    // rule. Without it this test would hold against a renderer that never
    // installs the package at all.
    let with_rule = sel::snapshot_rules(vec![sel::label(
        "/opt/a(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    assert_semanage_installed(&with_rule, "RUN semanage fcontext -a");
    assert!(
        !output.contains(sel::SEMANAGE_PACKAGE),
        "a section with neither a rule nor a port label installed semanage:\n{output}"
    );
}

/// The package is installed for the commands that need it. A section whose
/// every rule failed validation writes comments and no command, so there is
/// nothing to install for.
#[test]
fn selinux_semanage_not_installed_when_every_rule_is_unrenderable() {
    let unrenderable = sel::snapshot_rules(vec![
        sel::label("/tmp/it's", FcontextFileType::All, HTTPD_TYPE),
        sel::equivalence("/srv;rm -rf /", "/srv"),
    ]);
    let block = containerfile_block_text(&unrenderable);
    assert!(
        block.contains(sel::FCONTEXT_FIXME),
        "the fixture must actually reject its rules, or this proves nothing:\n{block}"
    );
    assert!(
        sel::block_commands(&unrenderable).is_empty(),
        "a rejected rule rendered a command:\n{block}"
    );
    let output = containerfile::render_containerfile(&unrenderable, None, None);
    assert!(
        !output.contains(sel::SEMANAGE_PACKAGE),
        "a section with no semanage command installed semanage:\n{output}"
    );

    // Paired positive: one of the same rules made renderable, same renderer.
    let renderable = sel::snapshot_rules(vec![sel::label(
        "/tmp/ok",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    assert_semanage_installed(&renderable, "RUN semanage fcontext -a");
}

/// The package is named once, in the main install `RUN`, and that `RUN`
/// comes before the section's first command that needs `semanage`. The
/// section itself installs nothing.
fn assert_semanage_installed(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
    first_semanage_prefix: &str,
) {
    let output = containerfile::render_containerfile(snap, None, None);
    let lines: Vec<&str> = output.lines().collect();
    let named: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == sel::SEMANAGE_NAME_LINE)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        named.len(),
        1,
        "the package is on the install line exactly once:\n{output}"
    );
    let install_at = lines[..named[0]]
        .iter()
        .rposition(|l| l.starts_with("RUN "))
        .expect("the name line belongs to a RUN");
    assert!(
        lines[install_at].starts_with("RUN dnf install -y"),
        "the package is named in the install RUN:\n{output}"
    );
    let first_semanage_at = lines
        .iter()
        .position(|l| l.starts_with(first_semanage_prefix))
        .unwrap_or_else(|| panic!("no line starting {first_semanage_prefix:?} in:\n{output}"));
    assert!(
        install_at < first_semanage_at,
        "the install must precede the first semanage command:\n{output}"
    );
    let block = containerfile_block_text(snap);
    assert!(
        !block.contains("dnf install"),
        "the SELinux section installs nothing itself:\n{block}"
    );
}

// --- Operand positions and paths ---------------------------------------------

use inspectah_core::types::selinux::{FcontextRule, SelinuxContext};

fn context_of(type_: &str, user: &str, level: Option<&str>) -> SelinuxContext {
    SelinuxContext {
        user: user.into(),
        role: "object_r".into(),
        type_: type_.into(),
        level: level.map(|l| l.to_string()),
    }
}

/// `-t`, `-s` and `-r` are the only operands a label command carries
/// **unquoted**, so the bare-token check, and no quoting, is what keeps them
/// inert.
#[test]
fn selinux_hostile_context_tokens_reject_the_rule() {
    const SPEC: &str = "/opt/tokens(/.*)?";
    // One case per unquoted field, each failing for a different reason: a
    // command substitution, whitespace, a backslash.
    let cases: &[(&str, &str, &str, Option<&str>)] = &[
        ("type", "t`c6_exec`", "system_u", Some("s0")),
        ("user", HTTPD_TYPE, "u u", Some("s0")),
        ("level", HTTPD_TYPE, "system_u", Some(r"s0\x")),
    ];
    for (field, type_, user, level) in cases {
        let snap = sel::snapshot_rules(vec![sel::label_with(
            SPEC,
            FcontextFileType::All,
            context_of(type_, user, *level),
        )]);
        let block = containerfile_block_text(&snap);
        assert!(
            block.lines().any(|l| l.starts_with(sel::FCONTEXT_FIXME)),
            "hostile {field}:\n{block}"
        );
        assert!(
            sel::block_commands(&snap).is_empty(),
            "hostile {field}:\n{block}"
        );
    }

    // Paired positive: the same three fields, carrying values that pass,
    // render the command.
    let ok = sel::snapshot_rules(vec![sel::label_with(
        SPEC,
        FcontextFileType::All,
        context_of(HTTPD_TYPE, "user_u", Some("s0-s0:c0")),
    )]);
    assert_eq!(
        rendered_runs(&ok),
        vec![sel::label_command(
            &quoted(SPEC),
            "-r s0-s0:c0 -s user_u -t httpd_sys_content_t"
        )]
    );
}

/// An excluded rule is a rule the user removed in the refine UI, or the
/// aggregate merge kept out.
#[test]
fn selinux_excluded_rules_render_nothing_anywhere() {
    const EXCLUDED: &str = "/opt/the-user-removed-this(/.*)?";
    const INCLUDED: &str = "/opt/a(/.*)?";

    let excluded_rule = |spec: &str| FcontextRule::Label {
        spec: spec.into(),
        file_type: FcontextFileType::All,
        context: sel::ctx(HTTPD_TYPE),
        disposition: Disposition::excluded(),
        aggregate: None,
        values: None,
    };

    let mixed = sel::snapshot_rules(vec![
        sel::label(INCLUDED, FcontextFileType::All, HTTPD_TYPE),
        excluded_rule(EXCLUDED),
    ]);
    assert_eq!(
        rendered_runs(&mixed),
        vec![sel::label_command(&quoted(INCLUDED), HTTPD_ARGS)],
        "an excluded rule renders no command"
    );
    let block = containerfile_block_text(&mixed);
    assert!(
        !block.contains(EXCLUDED),
        "an excluded rule reached the section, in a comment or otherwise:\n{block}"
    );

    // Excluded-only: no section content at all, so there is nothing to
    // install semanage for.
    let only_excluded = sel::snapshot_rules(vec![excluded_rule(EXCLUDED)]);
    let output = containerfile::render_containerfile(&only_excluded, None, None);
    assert!(!output.contains(EXCLUDED), "excluded-only:\n{output}");
    assert!(
        !output.contains(sel::SEMANAGE_PACKAGE),
        "excluded-only installed semanage:\n{output}"
    );
}

/// The `/srv` equivalence follows a top-level boundary, not a string prefix:
/// `/srv` itself and `/srv(/.*)?` need it, `/srvbackup` does not.
#[test]
fn selinux_srv_equivalence_follows_a_top_level_boundary_only() {
    let cases: &[(&str, bool)] = &[
        ("/srv", true),
        ("/srv(/.*)?", true),
        ("/srv/www(/.*)?", true),
        ("/srvbackup/data(/.*)?", false),
        ("/opt/srv/data(/.*)?", false),
    ];
    for (spec, expected) in cases {
        let snap = sel::on_srv_base(sel::snapshot_rules(vec![sel::label(
            spec,
            FcontextFileType::All,
            HTTPD_TYPE,
        )]));
        let emitted = rendered_runs(&snap).iter().any(|r| r.contains("-a -e"));
        assert_eq!(emitted, *expected, "{spec}");
    }
}

/// `-e` takes a literal path, so an equivalence operand refuses the regex
/// characters; a label `spec` is a regex and keeps them, quoted.
#[test]
fn selinux_regex_bytes_reject_an_equivalence_operand_and_render_in_a_spec() {
    for (name, byte) in [
        ("backslash", r"\"),
        ("star", "*"),
        ("bracket", "["),
        ("pipe", "|"),
    ] {
        let operand = format!("/tmp/a{byte}b");
        assert_rejected(
            &sel::snapshot_rules(vec![sel::equivalence(&operand, "/srv")]),
            &operand,
            &format!("equivalence subject with a {name}"),
        );
        assert_rejected(
            &sel::snapshot_rules(vec![sel::equivalence("/var/other", &operand)]),
            &operand,
            &format!("equivalence labeled_like with a {name}"),
        );
        let as_spec = sel::snapshot_rules(vec![sel::label(
            &operand,
            FcontextFileType::All,
            HTTPD_TYPE,
        )]);
        assert_eq!(
            rendered_runs(&as_spec),
            vec![sel::label_command(&quoted(&operand), HTTPD_ARGS)],
            "a label spec keeps its {name}"
        );
    }
}

/// No real file context expression holds whitespace.
#[test]
fn selinux_spec_with_whitespace_is_rejected() {
    assert_rejected(
        &sel::snapshot_rules(vec![sel::label(
            "/var/my srv",
            FcontextFileType::All,
            HTTPD_TYPE,
        )]),
        "/var/my srv",
        "a label spec carrying a space",
    );
}

/// Control characters are inert to the shell inside single quotes, but the
/// rendered Containerfile is read by someone who was not the scanner, and a
/// spec carrying CR or an ANSI escape displays as something other than its
/// bytes.
#[test]
fn selinux_control_characters_are_rejected() {
    for (name, byte) in [("carriage return", "\r"), ("escape", "\x1b")] {
        let spec = format!("/tmp/a{byte}b");
        assert_rejected(
            &sel::snapshot_rules(vec![sel::label(&spec, FcontextFileType::All, HTTPD_TYPE)]),
            &spec,
            &format!("a label spec carrying a {name}"),
        );
    }
}

/// A rule under the subject of the render's own equivalence is hazard (2):
/// lookup rewrites `/var/srv` to `/srv` first, so the rule never applies.
/// The comment hands the operator the path to use instead.
#[test]
fn selinux_rule_under_the_srv_equivalence_is_not_added() {
    const UNDER: &str = "/var/srv/data(/.*)?";
    let snap = sel::on_srv_base(sel::snapshot_rules(vec![
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE),
    ]));
    assert_eq!(
        rendered_runs(&snap),
        vec![
            SRV_EQUIVALENCE.to_string(),
            sel::label_command(&quoted("/srv/www(/.*)?"), HTTPD_ARGS),
        ]
    );
    let block = containerfile_block_text(&snap);
    assert!(
        block.contains(&format!(
            "# '{UNDER}' httpd_sys_content_t is not added: this image labels\n\
             # /var/srv like /srv, so the rule would never apply. Write it for the\n\
             # same path under /srv instead."
        )),
        "{block}"
    );

    // Paired positive: with no equivalence over it the same rule renders.
    let alone = sel::snapshot_rules(vec![sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE)]);
    assert_eq!(
        rendered_runs(&alone),
        vec![sel::label_command(&quoted(UNDER), HTTPD_ARGS)],
    );
}

/// `selinux_no_restorecon_outside_the_comment_sentence` skips comment lines.
/// This collects every carrier, comment or not, over the section layouts
/// that test's one fixture never produces.
#[test]
fn selinux_restorecon_appears_only_in_its_known_sentences() {
    const KNOWN: &[&str] = &[
        "# here runs restorecon. Data you restore into /var keeps the labels it",
        "# arrived with; run restorecon -R on it.",
    ];
    let fixtures: Vec<(&str, inspectah_core::snapshot::InspectionSnapshot)> = vec![
        ("host rule", host_snapshot()),
        (
            "equivalence only",
            sel::snapshot_rules(vec![sel::equivalence("/var/other", "/other")]),
        ),
        (
            "all unrenderable",
            sel::snapshot_rules(vec![sel::label(
                "/tmp/it's",
                FcontextFileType::All,
                HTTPD_TYPE,
            )]),
        ),
        (
            "sorted source",
            sel::snapshot(
                vec![sel::label(
                    "/opt/a(/.*)?",
                    FcontextFileType::All,
                    HTTPD_TYPE,
                )],
                FcontextSource::SemanageList,
                Vec::new(),
            ),
        ),
        (
            "port label only",
            sel::snapshot(
                Vec::new(),
                FcontextSource::PolicyStore,
                vec![sel::port_label("ssh_port_t", "tcp", "2222")],
            ),
        ),
    ];
    let mut seen: Vec<String> = Vec::new();
    for (case, snap) in fixtures {
        for line in containerfile_block_text(&snap).lines() {
            if !line.contains("restorecon") {
                continue;
            }
            assert!(
                KNOWN.contains(&line),
                "{case}: unexpected restorecon carrier {line:?}"
            );
            if !seen.iter().any(|s| s == line) {
                seen.push(line.to_string());
            }
        }
    }
    for known in KNOWN {
        assert!(
            seen.iter().any(|s| s == known),
            "no fixture reached the carrier {known:?}, so it is unchecked"
        );
    }
}

/// The FIXME names every failing operand with its reason and identifies the
/// rule. Whole-line, and transcribed here rather than built from the
/// renderer's own constants.
#[test]
fn selinux_unrenderable_cause_line_names_every_fault_and_the_rule() {
    const SPEC: &str = "/opt/tokens(/.*)?";
    const BAD_TYPE: &str = "t`c6_exec`";
    const BAD_SPEC: &str = "/tmp/a'b";
    const SPACED: &str = "/tmp/b c";

    let cases: Vec<(&str, FcontextRule, &str)> = vec![
        (
            "a type that is not a bare token",
            sel::label_with(
                SPEC,
                FcontextFileType::All,
                context_of(BAD_TYPE, "system_u", Some("s0")),
            ),
            "# FIXME: file context rule not carried: \"t`c6_exec`\" (type: it is not a bare token); the rule labels \"/opt/tokens(/.*)?\" as type \"t`c6_exec`\"",
        ),
        (
            "a spec carrying an apostrophe, with a good type",
            sel::label(BAD_SPEC, FcontextFileType::All, HTTPD_TYPE),
            "# FIXME: file context rule not carried: \"/tmp/a'b\" (spec: it carries an apostrophe or a control character); the rule labels \"/tmp/a'b\" as type \"httpd_sys_content_t\"",
        ),
        (
            "both the spec and the type",
            sel::label_with(
                BAD_SPEC,
                FcontextFileType::All,
                context_of(BAD_TYPE, "system_u", Some("s0")),
            ),
            "# FIXME: file context rule not carried: \"/tmp/a'b\" (spec: it carries an apostrophe or a control character), \"t`c6_exec`\" (type: it is not a bare token); the rule labels \"/tmp/a'b\" as type \"t`c6_exec`\"",
        ),
        (
            "an unlabel, whose identity reads differently",
            sel::unlabel(SPACED, FcontextFileType::All),
            "# FIXME: file context rule not carried: \"/tmp/b c\" (spec: it carries whitespace); the rule unlabels \"/tmp/b c\"",
        ),
        (
            "an equivalence operand that is a regex",
            sel::equivalence("/var/other", "/tmp/$(id)"),
            "# FIXME: file context rule not carried: \"/tmp/$(id)\" (labeled_like: it carries a regex character, and -e takes a literal path); the rule maps \"/var/other\" to \"/tmp/$(id)\"",
        ),
    ];

    for (case, rule, expected) in cases {
        let block = containerfile_block_text(&sel::snapshot_rules(vec![rule]));
        let cause = block
            .lines()
            .find(|l| l.starts_with(sel::FCONTEXT_FIXME))
            .unwrap_or_else(|| panic!("{case}: no FIXME in:\n{block}"));
        assert_eq!(cause, expected, "{case}");
    }
}

/// An equivalence the `RUN` does not write refuses nothing: an excluded row
/// leaves the rules under its subject alone.
#[test]
fn selinux_an_excluded_equivalence_refuses_nothing() {
    const UNDER: &str = "/var/srv/data(/.*)?";
    let snap = sel::snapshot_rules(vec![
        FcontextRule::Equivalence {
            subject: "/var/srv".into(),
            labeled_like: "/srv".into(),
            disposition: Disposition::excluded(),
            aggregate: None,
            values: None,
        },
        sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE),
    ]);
    assert_eq!(
        rendered_runs(&snap),
        vec![sel::label_command(&quoted(UNDER), HTTPD_ARGS)]
    );
}

/// Hazard (2) uses a name boundary, not a string prefix: `/var/srvbackup`
/// is a different directory.
#[test]
fn selinux_hazard_stops_at_the_name_boundary() {
    const SIBLING: &str = "/var/srvbackup/data(/.*)?";
    let snap = sel::on_srv_base(sel::snapshot_rules(vec![
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label(SIBLING, FcontextFileType::All, HTTPD_TYPE),
    ]));
    assert_eq!(
        rendered_runs(&snap),
        vec![
            SRV_EQUIVALENCE.to_string(),
            sel::label_command(&quoted("/srv/www(/.*)?"), HTTPD_ARGS),
            sel::label_command(&quoted(SIBLING), HTTPD_ARGS),
        ]
    );
    assert!(
        !containerfile_block_text(&snap).contains("is not added"),
        "a sibling of the equivalence subject must not be refused"
    );
}

/// The sorted-source caveat is about label commands, so a section whose
/// every label is refused carries none.
#[test]
fn selinux_a_section_of_refused_labels_carries_no_order_caveat() {
    let snap = sel::snapshot(
        vec![
            sel::equivalence("/var/srv", "/srv"),
            sel::label("/var/srv/data(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        ],
        FcontextSource::SemanageList,
        Vec::new(),
    );
    assert_eq!(
        rendered_runs(&snap),
        vec![sel::equivalence_command("/var/srv", "/srv")],
        "the label must be refused, or the assertion below proves nothing"
    );
    let block = containerfile_block_text(&snap);
    assert!(
        !block.contains("# NOTE:"),
        "no label command renders, so the order caveat must be absent:\n{block}"
    );
}

// ---------------------------------------------------------------------------
// Step 7: the three consumers (§ 4)
// ---------------------------------------------------------------------------
//
// The defect class these cover is the gap between what the Containerfile does
// and what a report says it does, so every "the report mentions X" assertion
// below has a paired case in which X is absent and the assertion fails. An
// assertion with no such pair passes against a report that says nothing.

use inspectah_core::types::aggregate::AggregatePrevalence;
use inspectah_pipeline::render::readme;

/// The two hosts the aggregate fixtures below are merged from.
const HOST_A: &str = "alpha";
const HOST_B: &str = "beta";

/// A label the aggregate merge or the operator kept out of the export.
fn excluded_label(spec: &str, aggregate: Option<AggregatePrevalence>) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.into(),
        file_type: FcontextFileType::All,
        context: sel::ctx(HTTPD_TYPE),
        disposition: Disposition::excluded(),
        aggregate,
        values: None,
    }
}

/// What the merge writes for a key only one of two hosts carries: one content
/// variant, so no `aggregate_count`.
fn partial_prevalence() -> AggregatePrevalence {
    AggregatePrevalence {
        count: 1,
        total: 2,
        hosts: vec![HOST_A.into()],
        aggregate_count: None,
        aggregate_hosts: None,
        payload_hosts: None,
        ..Default::default()
    }
}

/// What it writes for a key both hosts carry under differing content:
/// `aggregate_count` set, `aggregate_hosts` naming both sides. This is the
/// row that looks identical to the one above unless the renderer reads
/// `aggregate_count`.
fn contested_prevalence() -> AggregatePrevalence {
    AggregatePrevalence {
        count: 1,
        total: 2,
        hosts: vec![HOST_A.into()],
        aggregate_count: Some(2),
        aggregate_hosts: Some(vec![HOST_A.into(), HOST_B.into()]),
        payload_hosts: None,
        ..Default::default()
    }
}

/// A snapshot whose base maps `/var/srv` to `/opt`, so hazard (1) stops
/// the render's own `/var/srv = /srv` for its `/srv/www` label.
fn hazard_synthesis_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    let mut snap = needed_synthesis_snapshot();
    snap.baseline
        .as_mut()
        .expect("a baseline")
        .selinux
        .fcontext_rules
        .push(sel::equivalence("/var/srv", "/opt"));
    snap
}

/// The same label on a base with nothing in the way: the `RUN` adds the
/// equivalence.
fn needed_synthesis_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    sel::on_srv_base(sel::snapshot_rules(vec![sel::label(
        "/srv/www(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]))
}

/// The hazard (1) cause the reports give for [`hazard_synthesis_snapshot`].
const HAZARD_CAUSE: &str = "/var/srv follows /opt in this base, and adding this equivalence \
                            would replace that mapping without an error";

/// The report lines that name `needle`, so an assertion about one row cannot
/// be satisfied by a different row's text.
fn lines_naming<'a>(text: &'a str, needle: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.contains(needle)).collect()
}

/// A path as the HTML report carries it. The template engine escapes `/`,
/// so a raw path never appears in the rendered page.
fn html_path(path: &str) -> String {
    path.replace('/', "&#x2f;")
}

const FCONTEXT_HEADING: &str = "File Context Rules";
const ADD_EQUAL: &str = "semanage fcontext -a -e /srv /var/srv";

// ---- Audit report ---------------------------------------------------------

#[test]
fn audit_fcontext_section_shows_the_command_the_block_emits() {
    let snap = sel::snapshot_rules(vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    let md = audit::render_audit(&snap, &Default::default());
    assert!(
        md.contains(&sel::label_command(&quoted("/opt/app(/.*)?"), HTTPD_ARGS)),
        "the audit must carry the rule's command verbatim, not a paraphrase of it:\n{md}"
    );

    // Paired absence: with no rules collected there is no section to carry it.
    let empty = audit::render_audit(&sel::snapshot_rules(Vec::new()), &Default::default());
    assert!(
        !empty.contains(FCONTEXT_HEADING),
        "a snapshot with no file context rules must render no fcontext section:\n{empty}"
    );
}

#[test]
fn audit_names_the_two_kinds_of_excluded_row_differently() {
    let snap = sel::snapshot_rules(vec![
        excluded_label("/opt/partial", Some(partial_prevalence())),
        excluded_label("/opt/shared", Some(contested_prevalence())),
    ]);
    let md = audit::render_audit(&snap, &Default::default());

    let partial = lines_naming(&md, "/opt/partial").join("\n");
    let contested = lines_naming(&md, "/opt/shared").join("\n");
    assert!(
        partial.contains("this rule is on 1 of 2 hosts"),
        "a key only some hosts carry must say so: {partial:?}"
    );
    assert!(
        !partial.contains("disagree"),
        "a key no host disagrees about must not be reported as contested: {partial:?}"
    );
    assert!(
        contested.contains("disagree on its content") && contested.contains(HOST_B),
        "a contested key must say the hosts disagree and name the dissenter: {contested:?}"
    );

    // Paired absence: the same row with no content variants. `aggregate_count`
    // is the only discriminator, so if it is ignored this report is identical
    // to the one above and "disagree" survives.
    let uncontested = audit::render_audit(
        &sel::snapshot_rules(vec![
            excluded_label("/opt/partial", Some(partial_prevalence())),
            excluded_label("/opt/shared", Some(partial_prevalence())),
        ]),
        &Default::default(),
    );
    assert!(
        !uncontested.contains("disagree"),
        "no row here has content variants, so nothing may be reported as contested:\n{uncontested}"
    );
}

/// Each excluded rule's report line gives the reason its disposition
/// stores, from the catalog (convergence spec § 10), on both reports: a
/// fleet's `not_on_every_host` and `value_differs_across_hosts`, and a
/// single host's rule an edit excluded, which stores none.
#[test]
fn excluded_rules_give_their_stored_reason_on_both_reports() {
    use inspectah_core::defaults::reasons::DefaultReason;
    let with_reason = |spec: &str, prevalence, reason: DefaultReason| {
        let mut rule = excluded_label(spec, Some(prevalence));
        if let FcontextRule::Label { disposition, .. } = &mut rule {
            *disposition = Disposition::Decided {
                include: false,
                reason: Some(reason),
                edited: false,
            };
        }
        rule
    };
    let fleet = sel::snapshot_rules(vec![
        with_reason(
            "/opt/partial",
            partial_prevalence(),
            DefaultReason::NotOnEveryHost,
        ),
        with_reason(
            "/opt/shared",
            contested_prevalence(),
            DefaultReason::ValueDiffersAcrossHosts,
        ),
    ]);
    let partial_reason = inspectah_core::catalog::sentence(&DefaultReason::NotOnEveryHost);
    let contested_reason =
        inspectah_core::catalog::sentence(&DefaultReason::ValueDiffersAcrossHosts);
    let md = audit::render_audit(&fleet, &Default::default());
    let partial = lines_naming(&md, "/opt/partial").join("\n");
    let contested = lines_naming(&md, "/opt/shared").join("\n");
    assert!(
        partial.contains(&format!("excluded from the export: {partial_reason}")),
        "{partial}"
    );
    assert!(
        contested.contains(&format!("excluded from the export: {contested_reason}")),
        "{contested}"
    );
    let html = html_of(&fleet);
    assert!(
        html.contains(&partial_reason),
        "the HTML report gives the reason too"
    );
    assert!(
        html.contains(&contested_reason),
        "the HTML report gives the reason too"
    );

    // A single host's rule an edit excluded stores no reason, and says
    // only that it is excluded.
    let single = sel::snapshot_rules(vec![excluded_label("/opt/mine", None)]);
    let md = audit::render_audit(&single, &Default::default());
    let mine = lines_naming(&md, "/opt/mine").join("\n");
    assert!(
        mine.contains("not applied: excluded from the export.)"),
        "{mine}"
    );
}

#[test]
fn audit_lists_excluded_rows_rather_than_filtering_them() {
    let snap = sel::snapshot_rules(vec![
        sel::label("/opt/kept(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        excluded_label("/opt/dropped", Some(contested_prevalence())),
    ]);
    let md = audit::render_audit(&snap, &Default::default());
    assert!(
        md.contains("/opt/dropped"),
        "an excluded rule that vanishes from the report makes the exclusion invisible:\n{md}"
    );
    assert!(
        md.contains("/opt/kept(/.*)?"),
        "the included rule must be listed too:\n{md}"
    );

    // Paired absence: drop the row from the snapshot and it leaves the report.
    let without = audit::render_audit(
        &sel::snapshot_rules(vec![sel::label(
            "/opt/kept(/.*)?",
            FcontextFileType::All,
            HTTPD_TYPE,
        )]),
        &Default::default(),
    );
    assert!(
        !without.contains("/opt/dropped"),
        "a rule the snapshot does not carry must not appear:\n{without}"
    );
}

/// The audit's count and the Containerfile's count answer different questions
/// and must not be aligned: the audit lists dispositions and so counts
/// excluded rules, while the Containerfile introduces the block it carries.
/// Neither counts an `Unparsed` line, which nothing decided.
#[test]
fn audit_counts_decisions_where_the_containerfile_counts_what_it_carries() {
    let rules = vec![
        sel::label("/opt/a(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label("/opt/b(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        excluded_label("/opt/c", Some(partial_prevalence())),
        sel::unparsed("this line is not a rule"),
    ];
    let snap = sel::snapshot_rules(rules.clone());
    assert!(
        audit::render_audit(&snap, &Default::default()).contains("- **File context rules:** 3"),
        "the count line counts the three decision-bearing rules"
    );
    assert_eq!(
        sel::block_commands(&snap).len(),
        2,
        "the Containerfile writes the two rules it carries"
    );

    // Paired movement: a second unparsed line leaves the count alone, a
    // fourth decision moves it. Without the second half, a count line that
    // simply printed a constant would pass the first.
    let mut more_noise = rules.clone();
    more_noise.push(sel::unparsed("nor is this one"));
    assert!(
        audit::render_audit(&sel::snapshot_rules(more_noise), &Default::default())
            .contains("- **File context rules:** 3"),
        "an unparsed line is not a decision and must not move the count"
    );
    let mut more_rules = rules;
    more_rules.push(excluded_label("/opt/d", None));
    assert!(
        audit::render_audit(&sel::snapshot_rules(more_rules), &Default::default())
            .contains("- **File context rules:** 4"),
        "a fourth decision-bearing rule must move the count"
    );
}

#[test]
fn audit_names_the_fcontext_source() {
    let rules = vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )];
    let sorted = audit::render_audit(
        &sel::snapshot(rules.clone(), FcontextSource::SemanageList, Vec::new()),
        &Default::default(),
    );
    assert!(
        sorted.contains("sorted by expression"),
        "a sorted source must say the order is not insertion order:\n{sorted}"
    );

    // Paired absence: the policy store preserves insertion order, so the
    // caveat must not appear.
    let stored = audit::render_audit(
        &sel::snapshot(rules, FcontextSource::PolicyStore, Vec::new()),
        &Default::default(),
    );
    assert!(
        !stored.contains("sorted by expression"),
        "a policy-store source carries no sorting caveat:\n{stored}"
    );
}

/// The render's own equivalence that hazard (1) stops is reported as not
/// applied, with its cause.
#[test]
fn audit_reports_a_synthesis_a_hazard_stops() {
    let md = audit::render_audit(&hazard_synthesis_snapshot(), &Default::default());
    assert!(
        md.contains(&format!("not applied: {HAZARD_CAUSE}")),
        "a stopped synthesis must be reported as not applied, with its cause:\n{md}"
    );
    assert!(
        !containerfile_block_text(&hazard_synthesis_snapshot()).contains(ADD_EQUAL),
        "the premise of this case is that the RUN adds nothing"
    );

    // Paired positive: the same synthesis with a surviving trigger is
    // reported as the command the block runs, and carries no cause.
    let applied = audit::render_audit(&needed_synthesis_snapshot(), &Default::default());
    assert!(
        applied.contains(ADD_EQUAL),
        "an emitted synthesis must be reported as the command it is:\n{applied}"
    );
    assert!(
        !applied.contains(HAZARD_CAUSE),
        "an emitted synthesis must carry no not-applied cause:\n{applied}"
    );
}

// ---- HTML report ----------------------------------------------------------

fn html_of(snap: &inspectah_core::snapshot::InspectionSnapshot) -> String {
    report::render_report(
        snap,
        &inspectah_core::traits::renderer::RenderContext { target: None },
    )
}

#[test]
fn report_html_renders_commands_rather_than_the_debug_placeholder() {
    let html = html_of(&sel::snapshot_rules(vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert!(
        html.contains("semanage fcontext -a -t httpd_sys_content_t"),
        "the HTML report must show the command the build runs:\n{html}"
    );
    assert!(
        !html.contains("file_type:"),
        "the Task 10 `{{:?}}` placeholder must be gone:\n{html}"
    );

    // Paired absence: no rules, no section.
    let empty = html_of(&sel::snapshot_rules(Vec::new()));
    assert!(
        !empty.contains(FCONTEXT_HEADING),
        "a snapshot with no file context rules renders no fcontext list:\n{empty}"
    );
}

/// HTML is a decision surface. A row shown with no command and no cause reads
/// to an operator as "this will be added", which is the inverse of the truth.
#[test]
fn report_html_marks_a_stopped_synthesized_row_as_not_applied() {
    let html = html_of(&hazard_synthesis_snapshot());
    assert!(
        html.contains("not applied") && html.contains(&html_escape(HAZARD_CAUSE)),
        "a stopped synthesis must read as not applied, with its cause:\n{html}"
    );

    // Paired positive: the emitted one shows its command and no cause.
    let applied = html_of(&needed_synthesis_snapshot());
    assert!(
        applied.contains("semanage fcontext -a -e"),
        "an emitted synthesis must show its command:\n{applied}"
    );
    assert!(
        !applied.contains("not applied"),
        "an emitted synthesis must not read as skipped:\n{applied}"
    );
}

#[test]
fn report_html_lists_an_excluded_rule_with_its_reason() {
    let html = html_of(&sel::snapshot_rules(vec![excluded_label(
        "/opt/shared",
        Some(contested_prevalence()),
    )]));
    assert!(
        html.contains(&html_path("/opt/shared")) && html.contains("disagree on its content"),
        "an excluded contested rule must be listed with why it was excluded:\n{html}"
    );

    // Paired absence: the same rule included carries no exclusion sentence.
    let included = html_of(&sel::snapshot_rules(vec![sel::label(
        "/opt/shared",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert!(
        !included.contains("disagree"),
        "an included rule has nothing to disagree about:\n{included}"
    );
}

// ---- README ---------------------------------------------------------------

const README_SELINUX_HEADING: &str = "## SELinux file contexts";

#[test]
fn readme_selinux_paragraph_appears_only_when_rules_were_collected() {
    let md = readme::render_readme(&sel::snapshot_rules(vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert!(
        md.contains(README_SELINUX_HEADING),
        "a snapshot carrying file context rules needs the paragraph:\n{md}"
    );

    // Paired absence: nothing to say, so nothing is said.
    let empty = readme::render_readme(&sel::snapshot_rules(Vec::new()));
    assert!(
        !empty.contains(README_SELINUX_HEADING),
        "a snapshot with no file context rules must not grow the section:\n{empty}"
    );
}

#[test]
fn readme_carries_the_restored_data_restorecon_sentence() {
    let md = readme::render_readme(&sel::snapshot_rules(vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert!(
        md.contains("restorecon -R"),
        "data restored into /var keeps its old labels; the README has to say so:\n{md}"
    );

    let empty = readme::render_readme(&sel::snapshot_rules(Vec::new()));
    assert!(
        !empty.contains("restorecon -R"),
        "the sentence belongs to the section and leaves with it:\n{empty}"
    );
}

/// The caution is a caution, not a claim. Where the rules land was measured;
/// what happens to a policy store an admin edits on a deployed machine is an
/// inference from ostree merge semantics that nobody has run an install, a
/// boot and a switch against. A sentence that tells an operator what will
/// happen on evidence that thin is the confident misinformation this whole
/// task exists to stop shipping.
#[test]
fn readme_semanage_caution_states_no_unmeasured_mechanism() {
    let md = readme::render_readme(&sel::snapshot_rules(vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    let caution = lines_naming(&md, "on a deployed machine").join("\n");

    // Positive anchors first. Five absence assertions over phrasings that
    // were never present are satisfied by `"Do not run semanage."`, which
    // carries no hedge at all: the absences only mean something once the
    // hedge they are guarding is pinned down.
    assert!(
        caution.contains("not by running `semanage` on a deployed machine"),
        "the README must tell the operator to rebuild instead:\n{md}"
    );
    assert!(
        caution.contains("has not been tested"),
        "the caution must say the interaction is untested, which is why it is a caution:\n{caution}"
    );
    // Both directions. "A local change may not survive the next switch" is
    // not false, but it picks a side, and the likelier reading is the
    // reverse: the local edit wins and the image's rules never arrive.
    assert!(
        caution.contains("may not combine the way you expect")
            && caution.contains("may not fail visibly"),
        "the uncertainty must point both ways, not at one outcome:\n{caution}"
    );

    // The phrasings that would assert the untested outcome as fact.
    for claimed in [
        "silently loses",
        "will lose",
        "pins the policy store",
        "will be overwritten",
        "will not be applied",
        "may not survive",
    ] {
        assert!(
            !md.contains(claimed),
            "{claimed:?} states an unmeasured mechanism as fact:\n{caution}"
        );
    }
}

/// The section renders on rules collected, not rules included, so that an
/// operator who excluded all of them still learns the export carries none.
/// That makes the opening sentence a claim about a `RUN` that writes
/// nothing unless it branches.
#[test]
fn readme_does_not_claim_the_rules_are_written_when_every_rule_was_excluded() {
    let all_excluded = readme::render_readme(&sel::snapshot_rules(vec![excluded_label(
        "/opt/shared",
        Some(contested_prevalence()),
    )]));
    assert!(
        all_excluded.contains(README_SELINUX_HEADING),
        "an all-excluded set still needs the section, to say the export has none:\n{all_excluded}"
    );
    assert!(
        all_excluded.contains("None of this host's custom file context rules are in the export"),
        "an all-excluded set must say so:\n{all_excluded}"
    );
    assert!(
        !all_excluded.contains("The Containerfile writes"),
        "nothing is written here, so the README must not say anything is:\n{all_excluded}"
    );

    // Paired: one included rule and the sentence flips back.
    let some_included = readme::render_readme(&sel::snapshot_rules(vec![
        excluded_label("/opt/shared", Some(contested_prevalence())),
        sel::label("/opt/app(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]));
    assert!(
        some_included.contains("The Containerfile writes")
            && !some_included.contains("None of this host's"),
        "one included rule is written:\n{some_included}"
    );
}

// ---- The helper and the block cannot drift apart --------------------------

/// Every equivalence the report rows say is applied is an `-a -e` the
/// `RUN` writes, and there are no others. Nothing else pins the two
/// together.
#[test]
fn applied_equivalences_match_the_runs_add_equal_commands() {
    let cases: &[(&str, inspectah_core::snapshot::InspectionSnapshot)] = &[
        (
            "a port label and no fcontext rule at all",
            sel::snapshot(
                Vec::new(),
                FcontextSource::PolicyStore,
                vec![sel::port_label("ssh_port_t", "tcp", "2222")],
            ),
        ),
        (
            "an /opt rule, which needs no equivalence",
            sel::on_srv_base(sel::snapshot_rules(vec![sel::label(
                "/opt/app(/.*)?",
                FcontextFileType::All,
                HTTPD_TYPE,
            )])),
        ),
        ("one /srv rule", needed_synthesis_snapshot()),
        (
            "two /srv rules, one equivalence for both",
            sel::on_srv_base(sel::snapshot_rules(vec![
                sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
                sel::label("/srv/data(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            ])),
        ),
        (
            "a collected /var/srv = /srv in place of the render's own",
            sel::on_srv_base(sel::snapshot_rules(vec![
                sel::equivalence("/var/srv", "/srv"),
                sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            ])),
        ),
        (
            "an equivalence operand that fails validation",
            sel::snapshot_rules(vec![sel::equivalence("/opt/a(b)", "/opt/b")]),
        ),
        ("a synthesis hazard (1) stops", hazard_synthesis_snapshot()),
    ];

    for (name, snap) in cases {
        let applied = inspectah_pipeline::render::selinux::fcontext_summaries(snap)
            .iter()
            .filter_map(inspectah_pipeline::render::selinux::summary_command)
            .filter(|c| c.contains("-a -e"))
            .count();
        let rendered = sel::block_commands(snap)
            .iter()
            .filter(|c| c.starts_with("semanage fcontext -a -e "))
            .count();
        assert_eq!(
            applied, rendered,
            "the reports and the RUN disagree for {name}: the reports apply {applied} \
             equivalence(s) and the RUN writes {rendered}"
        );
    }
}

// ---- Whole-surface pins (§ 8.9 applied to the report surfaces) ------------
//
// Every other assertion here is a `contains` on one sentence, and a section
// in the wrong order, or carrying a duplicated row, satisfies all of them.
// These two compare a whole section against hand-transcribed text, the way
// `AFTER_TEXT` pins the block. The commands inside them come from the
// support module's transcription of the § 3.1 templates, not from the
// renderer, so the report is pinned against the same text the Containerfile
// tests are pinned against.
//
// Not a snapshot on purpose: a snapshot goes green on `insta accept`, which
// is the weakest pin in this suite's vocabulary.

/// The audit's fcontext subsection, heading to end of section. Panics when
/// absent, so a fixture that renders nothing fails rather than passing an
/// empty comparison.
fn audit_fcontext_section(md: &str) -> String {
    let start = md
        .find("#### File Context Rules")
        .unwrap_or_else(|| panic!("no fcontext section in the audit report:\n{md}"));
    let rest = &md[start..];
    // No line of a rendered command begins with `#`, so the next heading
    // ends the section.
    let end = rest[1..].find("\n#").map(|i| i + 1).unwrap_or(rest.len());
    rest[..end].trim_end().to_string()
}

/// The HTML report's fcontext list, heading to `</ul>`, with the template
/// engine's whitespace-only lines dropped. Those lines are `{% for %}`
/// artifacts that carry no content; everything else, indentation included,
/// is compared.
fn html_fcontext_list(html: &str) -> String {
    let start = html
        .find("<h4>File Context Rules</h4>")
        .unwrap_or_else(|| panic!("no fcontext list in the HTML report:\n{html}"));
    let rest = &html[start..];
    let end = rest
        .find("</ul>")
        .map(|i| i + "</ul>".len())
        .unwrap_or_else(|| panic!("the fcontext list is unterminated:\n{rest}"));
    rest[..end]
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// minijinja's HTML escaping, transcribed so an expected fragment can be
/// written as plain text. A change in what the engine escapes is a change to
/// the rendered page and should fail here.
fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
        .replace('/', "&#x2f;")
}

/// The sentence that opens the audit's fcontext section.
const AUDIT_FCONTEXT_INTRO: &str = "What the Containerfile's SELinux `RUN` does with each rule: the command it writes, or why it writes none.";

/// The § 5.1 host rule's two rows, as the reports name them.
const SYNTHESIS_ROW: &str = "/var/srv = /srv";
const SYNTHESIS_DISPOSITION: &str =
    "synthesized by inspectah: /srv is a link to /var/srv on this base; applied";
const HOST_RULE_ROW: &str = "/srv/www(/.*)? -> httpd_sys_content_t";

/// The hazard fixture's synthesized row: the base maps `/var/srv` to
/// `/opt`, so the render's own equivalence is not added.
const HAZARD_DISPOSITION: &str = "synthesized by inspectah: /srv is a link to /var/srv on this base; not applied: /var/srv follows /opt in this base, and adding this equivalence would replace that mapping without an error";

#[test]
fn audit_fcontext_section_matches_its_transcription_whole() {
    let host_rule = sel::label_command(&quoted("/srv/www(/.*)?"), HTTPD_ARGS);

    let expected_spec_fixture = format!(
        "#### File Context Rules\n\
         \n\
         {AUDIT_FCONTEXT_INTRO}\n\
         \n\
         **`{SYNTHESIS_ROW}`** ({SYNTHESIS_DISPOSITION})\n\
         \n\
         ```sh\n{ADD_EQUAL}\n```\n\
         \n\
         **`{HOST_RULE_ROW}`** (applied)\n\
         \n\
         ```sh\n{host_rule}\n```"
    );
    assert_eq!(
        audit_fcontext_section(&audit::render_audit(&host_snapshot(), &Default::default())),
        expected_spec_fixture
    );

    let expected_hazard = format!(
        "#### File Context Rules\n\
         \n\
         {AUDIT_FCONTEXT_INTRO}\n\
         \n\
         **`{SYNTHESIS_ROW}`** ({HAZARD_DISPOSITION})\n\
         \n\
         **`{HOST_RULE_ROW}`** (applied)\n\
         \n\
         ```sh\n{host_rule}\n```"
    );
    assert_eq!(
        audit_fcontext_section(&audit::render_audit(
            &hazard_synthesis_snapshot(),
            &Default::default()
        )),
        expected_hazard
    );
}

#[test]
fn report_html_fcontext_list_matches_its_transcription_whole() {
    let row = |name: &str, disposition: &str, command: Option<&str>| {
        let mut out = format!(
            "  <li>\n    <code>{}</code> ({})",
            html_escape(name),
            html_escape(disposition)
        );
        match command {
            Some(command) => out.push_str(&format!(
                "\n    <pre><code>{}</code></pre>\n  </li>",
                html_escape(command)
            )),
            None => out.push_str("\n  </li>"),
        }
        out
    };
    let host_rule = sel::label_command(&quoted("/srv/www(/.*)?"), HTTPD_ARGS);

    let expected_spec_fixture = format!(
        "<h4>File Context Rules</h4>\n<ul>\n{}\n{}\n</ul>",
        row(SYNTHESIS_ROW, SYNTHESIS_DISPOSITION, Some(ADD_EQUAL)),
        row(HOST_RULE_ROW, "applied", Some(&host_rule))
    );
    assert_eq!(
        html_fcontext_list(&html_of(&host_snapshot())),
        expected_spec_fixture
    );

    let expected_hazard = format!(
        "<h4>File Context Rules</h4>\n<ul>\n{}\n{}\n</ul>",
        row(SYNTHESIS_ROW, HAZARD_DISPOSITION, None),
        row(HOST_RULE_ROW, "applied", Some(&host_rule))
    );
    assert_eq!(
        html_fcontext_list(&html_of(&hazard_synthesis_snapshot())),
        expected_hazard
    );
}

/// § 3.1 asks the consumers to report a synthesis and a conflict the same way
/// everywhere. The two surfaces built the same parenthetical from the same
/// two clauses in different orders until they shared a formatter, and the
/// whole-surface pins above would both have passed through that divergence
/// if they had been written against the two surfaces separately.
#[test]
fn both_report_surfaces_word_a_row_identically() {
    for snap in [host_snapshot(), hazard_synthesis_snapshot()] {
        let md = audit::render_audit(&snap, &Default::default());
        let html = html_of(&snap);
        for row in inspectah_pipeline::render::selinux::fcontext_summaries(&snap) {
            let text = inspectah_pipeline::render::selinux::summary_disposition(&row);
            assert!(
                md.contains(&text),
                "the audit does not carry {text:?}:\n{md}"
            );
            assert!(
                html.contains(&html_escape(&text)),
                "the HTML report does not carry {text:?}:\n{html}"
            );
        }
    }
}

/// The hazard reaches all three surfaces: the Containerfile's comment and
/// both reports name the base's mapping.
#[test]
fn the_hazard_reaches_all_three_surfaces() {
    let snap = hazard_synthesis_snapshot();
    const FACT: &str = "/var/srv follows /opt in this base";
    assert!(
        containerfile_block_text(&snap).contains(&format!("# {FACT}")),
        "the Containerfile's comment does not carry {FACT:?}"
    );
    assert!(
        audit::render_audit(&snap, &Default::default()).contains(FACT),
        "the audit report does not carry {FACT:?}"
    );
    assert!(
        html_of(&snap).contains(&html_escape(FACT)),
        "the HTML report does not carry {FACT:?}"
    );
}

/// A carried unit from the vendor directory, owned as given.
fn test_carried_unit(
    name: inspectah_core::types::units::UnitName,
    owning_package: Option<String>,
) -> inspectah_core::types::units::CarriedUnit {
    use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package,
    };
    CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

// ---- Fleet defaults' reasons on both reports (convergence spec § 10) -----

/// Each default the fleet pass decides late has its decision and catalog
/// reason on the reports: a scheduled task's in the HTML report, the
/// tuned profile's on both, and each sysctl file's in the fleet branch of
/// both sysctl blocks.
#[test]
fn late_fleet_defaults_give_their_reasons_on_the_reports() {
    use inspectah_core::catalog::sentence;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::scheduled::{CronJob, ScheduledTaskSection};

    let excluded = |reason: DefaultReason| Disposition::Decided {
        include: false,
        reason: Some(reason),
        edited: false,
    };
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "fleet".into(),
        host_count: 3,
        hostnames: vec!["a".into(), "b".into(), "c".into()],
        merged_at: "2026-12-01T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: Default::default(),
        hosts: Vec::new(),
    });
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "/etc/cron.d/backup".into(),
            source: "cron.d".into(),
            disposition: excluded(DefaultReason::NotOnEveryHost),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: "throughput-performance".into(),
        tuned_disposition: excluded(DefaultReason::StockTunedProfile),
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            path: "/etc/sysctl.d/99-app.conf".into(),
            content: "vm.swappiness = 10\n".into(),
            disposition: excluded(DefaultReason::PerHostContent),
            ..Default::default()
        }],
        ..Default::default()
    });

    let not_everywhere = sentence(&DefaultReason::NotOnEveryHost);
    let stock = sentence(&DefaultReason::StockTunedProfile);
    let per_host = sentence(&DefaultReason::PerHostContent);

    let html = html_of(&snap);
    let cron_row = html
        .split("<tr>")
        .find(|row| row.contains("&#x2f;etc&#x2f;cron.d&#x2f;backup"))
        .expect("the cron job's row");
    assert!(cron_row.contains("Excluded"), "{cron_row}");
    assert!(cron_row.contains(&not_everywhere), "{cron_row}");
    assert!(
        html.contains(&stock),
        "the tuned profile's reason in the HTML report"
    );
    let sysctl_row = html
        .split("<tr>")
        .find(|row| row.contains("99-app.conf") && row.contains("Excluded"))
        .expect("the sysctl block's row for the file");
    assert!(sysctl_row.contains(&per_host), "{sysctl_row}");

    let md = audit::render_audit(&snap, &Default::default());
    assert!(
        md.contains(&format!("`throughput-performance`: excluded. {stock}")),
        "the tuned profile's reason in the audit report:\n{md}"
    );
    assert!(
        md.contains(&format!(
            "- `/etc/sysctl.d/99-app.conf`: excluded. {per_host}"
        )),
        "the fleet sysctl branch names the file's decision:\n{md}"
    );
}

// ---------------------------------------------------------------------------
// FROM comment (containerfile simplification spec § 7.1, § 6.1)
// ---------------------------------------------------------------------------

/// The RHEL 10.2 base the § 7.1 example was checked against.
const CHECKED_DIGEST: &str =
    "sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870";

fn rhel_10_2_baseline() -> inspectah_core::baseline::BaselineData {
    inspectah_core::baseline::BaselineData {
        image_digest: CHECKED_DIGEST.into(),
        packages: Default::default(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: inspectah_core::types::os::OsRelease {
            id: "rhel".into(),
            name: "Red Hat Enterprise Linux".into(),
            version_id: "10.2".into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

fn snapshot_from(
    image_ref: &str,
    strategy: inspectah_core::baseline::ResolutionStrategy,
    baseline: Option<inspectah_core::baseline::BaselineData>,
) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.target_image = Some(inspectah_core::baseline::TargetImageIdentity {
        image_ref: image_ref.into(),
        strategy,
    });
    snap.baseline = baseline;
    snap
}

/// The `FROM` line and the comment lines under it, up to the blank line.
fn from_block(snap: &InspectionSnapshot) -> Vec<String> {
    let output = containerfile::render_containerfile(snap, None, None);
    output
        .lines()
        .skip_while(|l| !l.starts_with("FROM "))
        .take_while(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Wrapped comment lines as one sentence run, without their `# `.
fn comment_text(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| l.strip_prefix("# ").expect("a comment line"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn from_comment_records_checked_release() {
    let snap = snapshot_from(
        "registry.redhat.io/rhel10/rhel-bootc:latest",
        inspectah_core::baseline::ResolutionStrategy::OsRelease,
        Some(rhel_10_2_baseline()),
    );
    assert_eq!(
        from_block(&snap),
        [
            "FROM registry.redhat.io/rhel10/rhel-bootc:latest",
            "# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each",
            "# new RHEL 10 minor release. verify-base.sh, after the packages, stops the",
            "# build if the base no longer has what this file relies on, and notes a",
            "# different release.",
        ]
    );
}

#[test]
fn from_comment_pinned_drops_latest_sentence() {
    let snap = snapshot_from(
        "registry.redhat.io/rhel10/rhel-bootc:10.2",
        inspectah_core::baseline::ResolutionStrategy::CliOverride,
        Some(rhel_10_2_baseline()),
    );
    let block = from_block(&snap);
    assert_eq!(block[0], "FROM registry.redhat.io/rhel10/rhel-bootc:10.2");
    let comment = comment_text(&block[1..]);
    assert!(
        comment
            .starts_with("Checked against RHEL 10.2 (digest sha256:c31402d782de). verify-base.sh,"),
        "{block:#?}"
    );
    assert!(!comment.contains("latest"), "{block:#?}");
}

/// Whether `latest` moves depends on the reference, not on who chose it:
/// a `--base-image` RHEL `:latest` reference still floats, so it keeps the
/// sentence (spec § 7.1 leaves it out only for a pinned reference).
#[test]
fn from_comment_override_latest_keeps_latest_sentence() {
    let snap = snapshot_from(
        "registry.redhat.io/rhel10/rhel-bootc:latest",
        inspectah_core::baseline::ResolutionStrategy::CliOverride,
        Some(rhel_10_2_baseline()),
    );
    assert_eq!(
        from_block(&snap),
        [
            "FROM registry.redhat.io/rhel10/rhel-bootc:latest",
            "# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each",
            "# new RHEL 10 minor release. verify-base.sh, after the packages, stops the",
            "# build if the base no longer has what this file relies on, and notes a",
            "# different release.",
        ]
    );
}

/// A digest pins the reference even when it also names the `latest` tag.
#[test]
fn from_comment_digest_pinned_latest_drops_latest_sentence() {
    let image_ref = format!("registry.redhat.io/rhel10/rhel-bootc:latest@{CHECKED_DIGEST}");
    let snap = snapshot_from(
        &image_ref,
        inspectah_core::baseline::ResolutionStrategy::CliOverride,
        Some(rhel_10_2_baseline()),
    );
    let block = from_block(&snap);
    assert_eq!(block[0], format!("FROM {image_ref}"));
    let comment = comment_text(&block[1..]);
    assert!(
        comment
            .starts_with("Checked against RHEL 10.2 (digest sha256:c31402d782de). verify-base.sh,"),
        "{block:#?}"
    );
    assert!(!comment.contains("minor release"), "{block:#?}");
}

#[test]
fn from_comment_base_unknown() {
    let snap = snapshot_from(
        "registry.redhat.io/rhel10/rhel-bootc:latest",
        inspectah_core::baseline::ResolutionStrategy::OsRelease,
        None,
    );
    assert_eq!(
        from_block(&snap),
        [
            "FROM registry.redhat.io/rhel10/rhel-bootc:latest",
            "# Not checked against a base image: the scan could not read one.",
        ]
    );
}

/// Only RHEL's default tag follows minor releases: a `latest` tag read from
/// a booted Fedora image gets no sentence about minors.
#[test]
fn from_comment_non_rhel_latest_has_no_minor_sentence() {
    let mut baseline = rhel_10_2_baseline();
    baseline.release = inspectah_core::types::os::OsRelease {
        id: "fedora".into(),
        name: "Fedora Linux".into(),
        version_id: "44".into(),
        ..Default::default()
    };
    let snap = snapshot_from(
        "quay.io/fedora/fedora-bootc:latest",
        inspectah_core::baseline::ResolutionStrategy::BootcStatus,
        Some(baseline),
    );
    let block = from_block(&snap);
    let comment = comment_text(&block[1..]);
    assert!(
        comment.starts_with(
            "Checked against Fedora Linux 44 (digest sha256:c31402d782de). verify-base.sh,"
        ),
        "{block:#?}"
    );
    assert!(!comment.contains("minor release"), "{block:#?}");
}
