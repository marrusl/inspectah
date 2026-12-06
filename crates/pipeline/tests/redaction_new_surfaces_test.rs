//! Redaction coverage tests for new inspector surfaces (services, storage, kernelboot).
//!
//! These tests plant known secrets in each new section and verify the redaction
//! engine detects and (where high-confidence) redacts them inline.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::redaction::{FindingKind, RedactionState};
use inspectah_core::types::storage::{CredentialRef, FstabEntry, StorageSection};
use inspectah_core::types::units::{SystemdDropIn, UnitSection};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use proptest::prelude::*;

// ---------------------------------------------------------------------------
// Test 1: Systemd drop-in with Environment= secret
// ---------------------------------------------------------------------------

#[test]
fn test_dropin_env_secret_redacted() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.units = Some(UnitSection {
        drop_ins: vec![SystemdDropIn {
            unit: "myapp.service".into(),
            path: "/etc/systemd/system/myapp.service.d/override.conf".into(),
            content: "[Service]\nEnvironment=DB_PASSWORD=secret123\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    // Secret value must be redacted inline
    let services = snapshot.units.as_ref().unwrap();
    assert!(
        !services.drop_ins[0].content.contains("secret123"),
        "secret value must be redacted from drop-in content"
    );
    assert!(
        services.drop_ins[0].content.contains("REDACTED_"),
        "drop-in content must contain redaction token"
    );

    // Finding must be recorded
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from drop-in scan"
    );
    assert!(
        snapshot
            .redactions
            .iter()
            .any(|f| f.path.contains("myapp.service")),
        "finding must reference the drop-in path"
    );
}

// ---------------------------------------------------------------------------
// Test 2: Mount options with credentials= path flagged
// ---------------------------------------------------------------------------

#[test]
fn test_mount_credential_option_flagged() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "//server/share".into(),
            mount_point: "/mnt/cifs".into(),
            fstype: "cifs".into(),
            options: "credentials=/etc/cifs-creds,uid=1000".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    // Credential reference in mount options must produce a finding
    assert!(
        !snapshot.redactions.is_empty(),
        "credential mount option must produce a finding"
    );
    assert!(
        snapshot
            .redactions
            .iter()
            .any(|f| f.path == "/etc/fstab"
                && f.finding_kind == Some(FindingKind::GenericCredential)),
        "finding must be GenericCredential for credential mount option"
    );
}

// ---------------------------------------------------------------------------
// Test 3: Mount options with password= flagged
// ---------------------------------------------------------------------------

#[test]
fn test_mount_password_option_flagged() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "//server/share".into(),
            mount_point: "/mnt/smb".into(),
            fstype: "cifs".into(),
            options: "password=hunter2,uid=1000".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    assert!(
        !snapshot.redactions.is_empty(),
        "password mount option must produce a finding"
    );
}

// ---------------------------------------------------------------------------
// Test 4: Credential refs flagged
// ---------------------------------------------------------------------------

#[test]
fn test_credential_ref_flagged() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.storage = Some(StorageSection {
        credential_refs: vec![CredentialRef {
            mount_point: "/mnt/backup".into(),
            credential_path: "/etc/backup-creds".into(),
            source: "fstab".into(),
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    assert!(
        !snapshot.redactions.is_empty(),
        "credential ref must produce a finding"
    );
    assert!(
        snapshot
            .redactions
            .iter()
            .any(|f| f.remediation.contains("/etc/backup-creds")),
        "finding remediation must reference the credential path"
    );
}

// ---------------------------------------------------------------------------
// Test 5: Kernel cmdline with password= redacted
// ---------------------------------------------------------------------------

#[test]
fn test_cmdline_password_redacted() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: "quiet crashkernel=auto password=hunter2 rd.lvm.lv=vg/root".into(),
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    // Password value must be redacted
    let kb = snapshot.kernel_boot.as_ref().unwrap();
    assert!(
        !kb.cmdline.contains("hunter2"),
        "password value must be redacted from cmdline"
    );
    assert!(
        kb.cmdline.contains("REDACTED_"),
        "cmdline must contain redaction token"
    );

    assert!(
        !snapshot.redactions.is_empty(),
        "cmdline password must produce a finding"
    );
    assert!(
        snapshot
            .redactions
            .iter()
            .any(|f| f.path == "/proc/cmdline"),
        "finding must reference /proc/cmdline"
    );
}

// ---------------------------------------------------------------------------
// Test 6: Dracut config snippet with secret scanned
// ---------------------------------------------------------------------------

/// The dracut config is a `config.files` entry now, so the config pass
/// is what redacts it. The earlier form of this test planted the file on
/// `KernelBootSection::dracut_conf`, the second copy that gave the same
/// file two rows.
#[test]
fn test_dracut_config_secret_scanned() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/dracut.conf.d/iscsi.conf".into(),
            category: ConfigCategory::Initramfs,
            content: "iscsi_password=mysecret\n".into(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    // Secret must be redacted inline
    let config = snapshot.config.as_ref().unwrap();
    assert!(
        !config.files[0].content.contains("mysecret"),
        "secret must be redacted from dracut config"
    );

    assert!(
        !snapshot.redactions.is_empty(),
        "dracut config secret must produce a finding"
    );
}

// ---------------------------------------------------------------------------
// Test 7: Modprobe config with secret scanned
// ---------------------------------------------------------------------------

#[test]
fn test_modprobe_config_secret_scanned() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/modprobe.d/custom.conf".into(),
            category: ConfigCategory::KernelModule,
            content: "options mymod secret=topSecret42\n".into(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    let config = snapshot.config.as_ref().unwrap();
    assert!(
        !config.files[0].content.contains("topSecret42"),
        "secret must be redacted from modprobe config"
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "modprobe config secret must produce a finding"
    );
}

// ---------------------------------------------------------------------------
// Test 8: Tuned custom profile with secret scanned
// ---------------------------------------------------------------------------

#[test]
fn test_tuned_profile_secret_scanned() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/tuned/custom/tuned.conf".into(),
            category: ConfigCategory::Tuned,
            content: "[main]\napi_key=sk-12345abcde\n".into(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    let config = snapshot.config.as_ref().unwrap();
    assert!(
        !config.files[0].content.contains("sk-12345abcde"),
        "secret must be redacted from tuned profile"
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "tuned profile secret must produce a finding"
    );
}

// ---------------------------------------------------------------------------
// Test 9: All three surfaces combined — full secrets review
// ---------------------------------------------------------------------------

#[test]
fn test_secrets_review_reports_all_findings() {
    let mut snapshot = InspectionSnapshot::new();

    // Services: drop-in with password
    snapshot.units = Some(UnitSection {
        drop_ins: vec![SystemdDropIn {
            unit: "db.service".into(),
            path: "/etc/systemd/system/db.service.d/env.conf".into(),
            content: "[Service]\nEnvironment=DB_PASSWORD=pass1\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    // Storage: credential ref + fstab with credentials=
    snapshot.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "//nas/share".into(),
            mount_point: "/mnt/nas".into(),
            fstype: "cifs".into(),
            options: "credentials=/root/.smbcreds".into(),
            ..Default::default()
        }],
        credential_refs: vec![CredentialRef {
            mount_point: "/mnt/nas".into(),
            credential_path: "/root/.smbcreds".into(),
            source: "fstab".into(),
        }],
        ..Default::default()
    });

    // Kernelboot: cmdline password. The dracut secret is a config entry.
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: "quiet password=bootpass".into(),
        ..Default::default()
    });
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/dracut.conf.d/net.conf".into(),
            category: ConfigCategory::Initramfs,
            content: "token=abc123\n".into(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    // At least: 1 drop-in + 1 fstab credential option + 1 credential ref + 1 cmdline + 1 dracut
    assert!(
        snapshot.redactions.len() >= 5,
        "expected at least 5 findings across all surfaces, got {}",
        snapshot.redactions.len()
    );

    // Verify inline redaction happened
    let services = snapshot.units.as_ref().unwrap();
    assert!(
        !services.drop_ins[0].content.contains("pass1"),
        "services secret must be redacted"
    );

    let kb = snapshot.kernel_boot.as_ref().unwrap();
    assert!(
        !kb.cmdline.contains("bootpass"),
        "cmdline secret must be redacted"
    );
}

// ---------------------------------------------------------------------------
// Test 10: Clean surfaces produce no false positives
// ---------------------------------------------------------------------------

#[test]
fn test_clean_surfaces_no_false_positives() {
    let mut snapshot = InspectionSnapshot::new();

    snapshot.units = Some(UnitSection {
        drop_ins: vec![SystemdDropIn {
            unit: "httpd.service".into(),
            path: "/etc/systemd/system/httpd.service.d/limits.conf".into(),
            content: "[Service]\nLimitNOFILE=65535\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    snapshot.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "/dev/sda1".into(),
            mount_point: "/boot".into(),
            fstype: "xfs".into(),
            options: "defaults".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: "quiet crashkernel=auto rd.lvm.lv=vg/root".into(),
        ..Default::default()
    });
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/dracut.conf.d/lvm.conf".into(),
            category: ConfigCategory::Initramfs,
            content: "add_dracutmodules+=\" lvm \"\n".into(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    assert!(
        snapshot.redactions.is_empty(),
        "clean surfaces must produce zero findings, got: {:?}",
        snapshot.redactions
    );

    // Trust state should be FullyRedacted (no findings = clean)
    match &snapshot.redaction_state {
        Some(RedactionState::FullyRedacted { .. }) => {}
        other => panic!("expected FullyRedacted for clean snapshot, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Mount unit findings: the mount source is scrubbed where it is stored
// ---------------------------------------------------------------------------

/// A local mount unit as the scan records it: the unit file is a config
/// entry, and the mount finding holds the mount point and `nofail` but no
/// copy of `What=`. Redaction scrubs the token in the config entry, so the
/// serialized snapshot no longer holds it, and leaves the finding as it
/// was: the mount point is a path, classified as an identifier.
#[test]
fn test_mount_unit_source_scrubbed_in_its_config_entry_only() {
    use inspectah_core::types::units::{MountUnitFinding, UnitFragment, UnitName, UnitSubject};

    const TOKEN: &str = "mount-source-91c2";
    let path = "/etc/systemd/system/srv-data.mount";
    let name = UnitName::try_from("srv-data.mount".to_owned()).unwrap();
    let finding = MountUnitFinding {
        unit: UnitSubject::new(name.clone(), UnitFragment::Local { file: name })
            .unwrap()
            .try_into()
            .unwrap(),
        state_change: None,
        mount_point: Some("/srv/data".into()),
        nofail: Some(true),
        aggregate: None,
    };
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: path.into(),
            content: format!(
                "[Mount]\nWhat=https://files.example/volume?token={TOKEN}\nWhere=/srv/data\n"
            ),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });
    snapshot.units = Some(UnitSection {
        mount_findings: vec![finding.clone()],
        ..Default::default()
    });
    // Presence first: the token is in the snapshot before the pass.
    assert!(serde_json::to_string(&snapshot).unwrap().contains(TOKEN));

    redact(&mut snapshot, &RedactOptions::default());

    let written = serde_json::to_string(&snapshot).unwrap();
    assert!(!written.contains(TOKEN), "{written}");
    assert!(
        snapshot.redactions.iter().any(|f| f.path == path),
        "the finding names the unit file: {:?}",
        snapshot.redactions
    );
    assert_eq!(
        snapshot.units.as_ref().unwrap().mount_findings,
        vec![finding]
    );
}

// ---------------------------------------------------------------------------
// SELinux module text
// ---------------------------------------------------------------------------

/// A local module named `name` holding `cil`, as the collector records it.
fn local_module(name: &str, cil: &str) -> inspectah_core::types::selinux::LocalModule {
    inspectah_core::types::selinux::LocalModule {
        name: name.to_owned().try_into().expect("a module name"),
        cil: cil.to_owned(),
        redacted: false,
        aggregate: None,
    }
}

/// A module's CIL takes the file-content pass, keyed by the path the
/// export stages it at: a credential in it is replaced in the snapshot,
/// a URL password is masked, and `redacted` is set. A module with no
/// credential keeps its text byte for byte, and `redacted` stays false.
#[test]
fn module_cil_scrubbed_by_the_content_pass() {
    use inspectah_core::types::selinux::SelinuxSection;

    const PASSWORD: &str = "inspectah-sentinel-credential-7c1d";
    const URL_PASSWORD: &str = "inspectah-sentinel-url-2e6a";
    let secret = format!(
        "(type myapp_t)\n\
         ; password={PASSWORD}\n\
         ; mirror https://deploy:{URL_PASSWORD}@repo.example.com/policy\n\
         (typeattributeset domain (myapp_t))\n"
    );
    let clean = "(type other_t)\n(roletype object_r other_t)\n";
    let mut snapshot = InspectionSnapshot::new();
    snapshot.selinux = Some(SelinuxSection {
        custom_modules: vec![local_module("myapp", &secret), local_module("other", clean)],
        ..Default::default()
    });
    let before = serde_json::to_string(&snapshot).unwrap();
    assert!(before.contains(PASSWORD) && before.contains(URL_PASSWORD));

    redact(&mut snapshot, &RedactOptions::default());

    let written = serde_json::to_string(&snapshot).unwrap();
    for needle in [PASSWORD, URL_PASSWORD] {
        assert!(!written.contains(needle), "{needle} survived: {written}");
    }
    let modules = &snapshot.selinux.as_ref().unwrap().custom_modules;
    assert!(modules[0].redacted, "{:?}", modules[0]);
    assert!(modules[0].cil.contains("REDACTED_"), "{}", modules[0].cil);
    assert!(
        modules[0].cil.contains("[REDACTED]@repo.example.com"),
        "{}",
        modules[0].cil
    );
    // The statements around the secrets are left as written.
    assert!(
        modules[0].cil.starts_with("(type myapp_t)\n"),
        "{}",
        modules[0].cil
    );
    assert!(
        modules[0]
            .cil
            .ends_with("(typeattributeset domain (myapp_t))\n"),
        "{}",
        modules[0].cil
    );
    assert_eq!(modules[1].cil, clean);
    assert!(!modules[1].redacted);
    assert!(
        snapshot
            .redactions
            .iter()
            .any(|f| f.path == "selinux/modules/myapp.cil"),
        "a finding names the staged path: {:?}",
        snapshot.redactions
    );
    assert!(
        snapshot
            .redactions
            .iter()
            .all(|f| f.path != "selinux/modules/other.cil"),
        "{:?}",
        snapshot.redactions
    );
}

/// `module_is_redacted` answers for staging and the render: the flag, or
/// a CIL that holds either placeholder form, which covers a snapshot
/// redacted elsewhere and imported with the flag false.
#[test]
fn module_is_redacted_forms() {
    use inspectah_core::types::selinux::module_is_redacted;

    let flagged = inspectah_core::types::selinux::LocalModule {
        redacted: true,
        ..local_module("flagged", "(type a_t)\n")
    };
    // (case, CIL with `redacted: false`, expected)
    let cases = [
        (
            "numbered token",
            "; password=REDACTED_PASSWORD_1\n(type a_t)\n",
            true,
        ),
        (
            "numbered token, two-word kind",
            "(type a_t) ; REDACTED_GENERIC_CREDENTIAL_12\n",
            true,
        ),
        (
            "URL mask only",
            "; https://[REDACTED]@host/\n(type a_t)\n",
            true,
        ),
        ("clean", "(type a_t)\n(roletype object_r a_t)\n", false),
        ("prefix with no number", "(type REDACTED_t)\n", false),
        (
            "prefix and kind with no number",
            "(type REDACTED_KIND_t)\n",
            false,
        ),
        (
            "bracketed word that is not the mask",
            "; [redacted]\n",
            false,
        ),
        (
            "`_` and a digit right after the prefix",
            "; REDACTED__1\n",
            false,
        ),
        ("a kind of `_`", "; REDACTED___1\n", true),
        (
            "run broken before the number",
            "; REDACTED_KIND _1\n",
            false,
        ),
        (
            "prefix after a partial prefix",
            "; REDACTEDREDACTED_K_1\n",
            true,
        ),
        ("prefix after a stray first byte", "; RREDACTED_K_1\n", true),
        ("token at the very end", "; REDACTED_K_1", true),
    ];
    for (case, cil, expected) in cases {
        assert_eq!(
            module_is_redacted(&local_module("m", cil)),
            expected,
            "{case}: {cil:?}"
        );
    }
    assert!(module_is_redacted(&flagged), "the flag alone");
}

/// The pattern of configtree's `REDACTION_TOKEN_RE`, which core's
/// dependency-free token check must match case for case.
const REDACTION_TOKEN_PATTERN: &str = r"REDACTED_[A-Z0-9_]+_[0-9]+";

proptest! {
    // No regression file: a failure prints its minimal input instead.
    #![proptest_config(ProptestConfig {
        cases: 512,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// `module_is_redacted` on text with no URL mask agrees with the token
    /// regex. The pieces put prefixes, partial prefixes, run breaks, `_`
    /// and digits next to each other, where a hand-written scan goes wrong.
    #[test]
    fn module_is_redacted_matches_the_token_pattern(
        pieces in proptest::collection::vec(
            proptest::sample::select(vec![
                "REDACTED_", "REDACTED", "RED", "R", "_", "1", "K", "t", " ", "\n",
            ]),
            0..12,
        )
    ) {
        use inspectah_core::types::selinux::module_is_redacted;

        let token = regex::Regex::new(REDACTION_TOKEN_PATTERN).expect("a valid pattern");
        let cil = pieces.concat();
        prop_assert_eq!(
            module_is_redacted(&local_module("m", &cil)),
            token.is_match(&cil),
            "{:?}",
            cil
        );
    }
}
