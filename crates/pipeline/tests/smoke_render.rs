//! Renderer smoke tests — verify each inspector's data reaches the correct
//! artifact consumers.
//!
//! These are SMOKE tests: they prove data REACHES the renderer, not that every
//! field is perfectly formatted. Each test builds a snapshot manually (no
//! inspector execution), calls the relevant renderer, and checks for key
//! markers in the output.
use inspectah_core::types::Disposition;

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

    configtree::write_config_tree(&snap, dir.path()).unwrap();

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

    configtree::write_config_tree(&snap, dir.path()).unwrap();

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
// SELinux file context rules — spec § 3.1, § 5.1, § 8.9 render half
//
// These are not smoke tests. The emitted commands are the whole of the
// decision the renderer makes about the target system, so every one of them is
// compared whole against the § 3.1 template with its placeholders filled
// (§ 8.9), never by substring.
// ---------------------------------------------------------------------------

use crate::selinux_support as sel;
use inspectah_core::types::selinux::{FcontextFileType, FcontextSource};

/// § 5.1's "After" text for the host's own rule, quoted whole. The fixture is
/// the one the spec rendered it from: one `Label` on `/srv/www(/.*)?` and the
/// pre-existing `ssh_port_t` port label.
const AFTER_TEXT: &str = r#"# SELinux file contexts (1 custom rule). Labels for image content are computed
# when bootc pulls the image, from the image's own policy under /etc/selinux, so
# a rule only needs to be in the policy store: no restorecon at build time. Each
# rule is a step of selinux/apply-file-contexts.sh or a FIXME below saying why
# it could not be one. Data you restore into /var (/var/srv included) keeps the
# labels it arrived with; run restorecon -R on it before starting the services
# that use it.
# The file context and port rules below need semanage, which this base does not
# carry; policycoreutils-python-utils provides it.
RUN dnf install -y policycoreutils-python-utils \
    && dnf clean all \
    && rm -rf \
        /var/cache/dnf \
        /var/lib/dnf/history* \
        /var/log/dnf* \
        /var/log/hawkey.log \
        /var/log/rhsm
# selinux/apply-file-contexts.sh replays these rules; read it for what each step does.
COPY selinux/apply-file-contexts.sh /tmp/apply-file-contexts.sh
RUN bash /tmp/apply-file-contexts.sh && rm /tmp/apply-file-contexts.sh
# 1 custom SELinux port label(s) detected
RUN semanage port -a -t ssh_port_t -p tcp 2222"#;

/// The script the host's own rule stages, quoted whole: the header, the
/// replay paragraph, the `/var/srv` equivalence the `/srv` rule needs, then
/// the rule. The equivalence and the rule are the § 3.1 forms as script
/// steps; the per-step templates pin them separately.
const AFTER_SCRIPT: &str = r#"#!/bin/bash
# Replays the source host's custom SELinux file context rules into this
# image's policy store. inspectah wrote it from the scan; the Containerfile
# copies it in and runs it once.
#
# Each step reads the image's own local rules before it changes anything,
# because the export cannot see the base image's policy. A step that cannot
# proceed safely prints a FIXME and either skips its rule or stops the build.
#
# Labels are computed when bootc pulls the image, so nothing here runs
# restorecon.
set -euo pipefail

# Each rule removes its own key from the local store if present, then adds it, or
# modifies it when the target policy defines the key; the rules end the local
# list in the order the source host held them. A rule whose path the target
# already maps as an equivalence is skipped with a FIXME in the build output,
# because deleting its key would delete that equivalence.

# /srv is a symlink to /var/srv on this base and the policy has no /var/srv alias;
# this makes every /srv rule, stock and custom, apply to the real path. The
# equivalence is added when absent and left alone when identical; a different
# target mapping stops the build with an instruction.
eqs="$(semanage fcontext -l -C)" || { printf 'FIXME: could not list the target file contexts before adding the equivalence for %s; fix semanage in the base, or exclude this rule, then rebuild\n' '/var/srv' >&2; exit 1; }
eq="$(printf '%s\n' "$eqs" | awk -v s='/var/srv' '$2 == "=" && $1 == s { print $3 }')"
if [ -z "$eq" ]; then
  semanage fcontext -a -e '/srv' '/var/srv'
elif [ "$eq" != '/srv' ]; then
  printf 'FIXME: %s is already equivalent to %s on the target, not %s; delete that equivalence with semanage fcontext -d -e %s %s, or exclude this rule, then rebuild\n' '/var/srv' "$eq" '/srv' "$eq" '/var/srv' >&2
  exit 1
fi

# /srv/www(/.*)? -> httpd_sys_content_t
spec='/srv/www(/.*)?'
eqs="$(semanage fcontext -l -C)" || { printf 'FIXME: could not list the target file contexts before replaying the rule for %s; fix semanage in the base, or exclude this rule, then rebuild\n' "$spec" >&2; exit 1; }
subjects="$(printf '%s\n' "$eqs" | awk '$2 == "=" { print $1 }')"
if grep -qxF -- "$spec" <<<"$subjects"; then
  printf 'FIXME: skipped the file context rule for %s; the target maps that path as an equivalence, which semanage fcontext -d would delete instead of a label; delete it with semanage fcontext -d -e <its target> %s, or exclude this rule, then rebuild\n' "$spec" "$spec" >&2
else
  semanage fcontext -d "$spec" 2>/dev/null || true
  semanage fcontext -a -t httpd_sys_content_t "$spec" \
    || semanage fcontext -m -t httpd_sys_content_t "$spec"
fi
"#;

const HTTPD_TYPE: &str = "httpd_sys_content_t";
const HTTPD_ARGS: &str = "-t httpd_sys_content_t";

/// The host rule's snapshot: § 5.1's "Before" and "After" are both this one.
fn host_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    sel::snapshot(
        vec![sel::label(
            "/srv/www(/.*)?",
            FcontextFileType::All,
            HTTPD_TYPE,
        )],
        FcontextSource::PolicyStore,
        vec![sel::port_label("ssh_port_t", "tcp", "2222")],
    )
}

/// The block as a build runs it: the Containerfile's lines with the file
/// context script's `RUN` replaced by the script's steps and comments.
fn render_block_text(snap: &inspectah_core::snapshot::InspectionSnapshot) -> String {
    sel::expanded_block(snap).join("\n")
}

/// The block exactly as the Containerfile carries it.
fn containerfile_block_text(snap: &inspectah_core::snapshot::InspectionSnapshot) -> String {
    let output = containerfile::render_containerfile(snap, None, None);
    sel::selinux_block(&output).join("\n")
}

fn rendered_runs(snap: &inspectah_core::snapshot::InspectionSnapshot) -> Vec<String> {
    sel::block_runs(snap)
        .into_iter()
        .map(|r| r.rendered)
        .collect()
}

/// The `RUN` of the install precondition, which leads every block that renders
/// a rule or a port label. Its two comment lines are not part of the `RUN`;
/// everything from index 2 on is, continuations included.
fn install_run() -> String {
    sel::INSTALL_PRECONDITION[2..].join("\n")
}

#[test]
fn selinux_block_renders_the_spec_after_text() {
    assert_eq!(containerfile_block_text(&host_snapshot()), AFTER_TEXT);
}

/// The logic the block once carried inline is the staged script's, and it
/// reads on its own: a header saying what and why, strict mode, then plain
/// steps.
#[test]
fn selinux_script_renders_whole_for_the_host_rule() {
    assert_eq!(
        inspectah_pipeline::render::selinux::fcontext_script(&host_snapshot()).as_deref(),
        Some(AFTER_SCRIPT)
    );
}

/// A block whose rules all render as FIXMEs, and a block of port labels
/// alone, stage no script and copy none.
#[test]
fn selinux_no_script_without_a_replayed_rule() {
    for snap in [
        sel::snapshot(
            Vec::new(),
            FcontextSource::PolicyStore,
            vec![sel::port_label("ssh_port_t", "tcp", "2222")],
        ),
        sel::snapshot_rules(vec![sel::unparsed("garbage line")]),
    ] {
        assert_eq!(
            inspectah_pipeline::render::selinux::fcontext_script(&snap),
            None
        );
        let block = containerfile_block_text(&snap);
        assert!(!block.contains("apply-file-contexts.sh"), "{block}");
    }
}

#[test]
fn selinux_two_rules_render_two_guarded_forms_in_collected_order() {
    let snap = sel::snapshot_rules(vec![
        sel::label("/opt/alpha(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label("/opt/beta(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    assert_eq!(
        rendered_runs(&snap),
        vec![
            install_run(),
            sel::rule1_rendered("/opt/alpha(/.*)?", "", HTTPD_ARGS),
            sel::rule1_rendered("/opt/beta(/.*)?", "", HTTPD_ARGS),
        ]
    );
}

#[test]
fn selinux_directory_rule_carries_f_d_on_all_three_commands() {
    let snap = sel::snapshot_rules(vec![sel::label(
        "/opt/dir(/.*)?",
        FcontextFileType::Directory,
        HTTPD_TYPE,
    )]);
    let expected = sel::rule1_rendered("/opt/dir(/.*)?", " -f d", "-f d -t httpd_sys_content_t");
    // The three commands are the `-d`, the `-a`, and the `-m`; the whole-body
    // comparison below pins each, and this count says so in one line.
    assert_eq!(expected.matches("-f d").count(), 3);
    assert_eq!(rendered_runs(&snap), vec![install_run(), expected]);
}

#[test]
fn selinux_unlabel_renders_none_inside_the_same_guard() {
    let snap = sel::snapshot_rules(vec![sel::unlabel("/opt/none(/.*)?", FcontextFileType::All)]);
    assert_eq!(
        rendered_runs(&snap),
        vec![
            install_run(),
            sel::rule1_rendered("/opt/none(/.*)?", "", "-t '<<none>>'"),
        ]
    );
}

/// The only reachable pattern where `-f` meets a `-t` that did not come from
/// a context: `Unlabel` carries no context field at all, so `-t '<<none>>'` is
/// a literal. § 5.1 states both halves and never crosses them.
#[test]
fn selinux_unlabel_with_a_file_type_carries_both_flags() {
    let spec = "/opt/none(/.*)?";
    let snap = sel::snapshot_rules(vec![sel::unlabel(spec, FcontextFileType::Directory)]);
    assert_eq!(
        rendered_runs(&snap),
        vec![
            install_run(),
            sel::rule1_rendered(spec, " -f d", "-f d -t '<<none>>'"),
        ]
    );
}

/// `-r` is suppressed for `None` and for `Some("s0")` alike. Every other
/// fixture in this file uses `Some(..)`, so `None` is a branch nothing else
/// reaches — the shape an `unwrap_or` gets wrong.
#[test]
fn selinux_level_none_suppresses_the_range_flag() {
    let spec = "/opt/level(/.*)?";
    let cases: &[(&str, Option<&str>, &str)] = &[
        ("level None", None, "-t httpd_sys_content_t"),
        ("level s0", Some("s0"), "-t httpd_sys_content_t"),
        // Paired positive, in this test rather than another, so the two
        // suppressions above are read against a case that does emit `-r`.
        (
            "level s0-s0:c0",
            Some("s0-s0:c0"),
            "-r s0-s0:c0 -t httpd_sys_content_t",
        ),
    ];
    for (case, level, am_args) in cases {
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
            vec![install_run(), sel::rule1_rendered(spec, "", am_args)],
            "{case}"
        );
    }
}

/// `-f`, `-r`, `-s`, `-t`, in that order on the `-a` and the `-m`, with the
/// `-d` carrying only `-f` and the spec. No spec section fixes the order; it
/// is a ruling, recorded at `sel::FLAG_ORDER`.
#[test]
fn selinux_optional_context_flags_render_in_canonical_order() {
    let cases: &[(&str, &str, &str, FcontextFileType, &str, &str)] = &[
        // case, user, level, file type, expected -d extra, expected -a/-m args
        (
            "non-default user",
            "user_u",
            "s0",
            FcontextFileType::All,
            "",
            "-s user_u -t httpd_sys_content_t",
        ),
        (
            "non-default level",
            "system_u",
            "s0-s0:c0",
            FcontextFileType::All,
            "",
            "-r s0-s0:c0 -t httpd_sys_content_t",
        ),
        (
            "all four flags",
            "user_u",
            "s0-s0:c0",
            FcontextFileType::Directory,
            " -f d",
            "-f d -r s0-s0:c0 -s user_u -t httpd_sys_content_t",
        ),
    ];

    for (case, user, level, file_type, d_args, am_args) in cases {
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
            vec![install_run(), sel::rule1_rendered(spec, d_args, am_args)],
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
fn selinux_no_run_line_contains_echo() {
    // Every form the block can emit, in one fixture, so the ban is checked
    // against a block that actually holds each of them.
    let snap = sel::snapshot(
        vec![
            sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            sel::unlabel("/opt/none(/.*)?", FcontextFileType::Directory),
            sel::equivalence("/home1", "/home"),
        ],
        FcontextSource::SemanageList,
        vec![sel::port_label("ssh_port_t", "tcp", "2222")],
    );
    let runs = sel::block_runs(&snap);
    // The ban is on the diagnostic form, so prove the fixture rendered a
    // diagnostic. Without this the loop below passes over a block whose rules
    // all came out as comments, which is not the thing being banned.
    assert!(
        runs.iter().any(|r| r.rendered.contains("printf 'FIXME:")),
        "the fixture rendered no build-time diagnostic, so the echo ban is vacuous"
    );
    for run in &runs {
        assert!(
            !run.rendered.contains("echo"),
            "a RUN of the block uses echo:\n{}",
            run.rendered
        );
    }
}

#[test]
fn selinux_no_restorecon_outside_the_comment_sentence() {
    let block = render_block_text(&host_snapshot());
    assert!(
        block.contains("run restorecon -R on"),
        "the block must keep the § 5.1 sentence about data restored into /var"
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
    // `-m -e` is the form semanage has no handler for; the equivalence path is
    // add-or-refuse, never modify.
    let snap = sel::snapshot_rules(vec![
        sel::equivalence("/var/srv", "/srv"),
        sel::equivalence("/home1", "/home"),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    let block = render_block_text(&snap);
    assert!(
        block.contains("-a -e"),
        "the fixture must render at least one equivalence, or the ban below is vacuous"
    );
    assert!(
        !block.contains("-m -e"),
        "the block emits `-m -e`:\n{block}"
    );
}

#[test]
fn selinux_equivalence_run_appears_once_for_two_srv_rules_and_never_for_opt() {
    let srv = sel::snapshot_rules(vec![
        sel::label("/srv/alpha(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label("/srv/beta(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    assert_eq!(
        rendered_runs(&srv),
        vec![
            install_run(),
            sel::rule2_rendered("/var/srv", "/srv"),
            sel::rule1_rendered("/srv/alpha(/.*)?", "", HTTPD_ARGS),
            sel::rule1_rendered("/srv/beta(/.*)?", "", HTTPD_ARGS),
        ]
    );

    let opt = sel::snapshot_rules(vec![sel::label(
        "/opt/alpha(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    assert_eq!(
        rendered_runs(&opt),
        vec![
            install_run(),
            sel::rule1_rendered("/opt/alpha(/.*)?", "", HTTPD_ARGS),
        ]
    );
}

#[test]
fn selinux_collected_srv_equivalence_and_the_synthesis_emit_one_run() {
    let snap = sel::snapshot_rules(vec![
        sel::equivalence("/var/srv", "/srv"),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    let runs = sel::block_runs(&snap);
    let equivalences: Vec<&String> = runs
        .iter()
        .map(|r| &r.rendered)
        .filter(|r| r.contains("-a -e"))
        .collect();
    assert_eq!(
        equivalences,
        vec![&sel::rule2_rendered("/var/srv", "/srv")],
        "the collected row and the synthesized one are one equivalence, emitted once"
    );
}

#[test]
fn selinux_conflicting_collected_equivalence_emits_no_run_and_a_fixme_naming_both() {
    // The collected target shares no suffix with `/var/srv` or `/srv`, so
    // naming it in the FIXME is a fact a test can check on its own. An earlier
    // `/opt/srv` could not be told apart from the synthesized `/srv`.
    const COLLECTED_TARGET: &str = "/mnt/data";
    let snap = sel::snapshot_rules(vec![
        sel::equivalence("/var/srv", COLLECTED_TARGET),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    let block = render_block_text(&snap);
    for run in sel::block_runs(&snap) {
        assert!(
            !run.rendered.contains("-a -e"),
            "a conflicting equivalence pair must emit no equivalence RUN:\n{}",
            run.rendered
        );
    }
    assert!(
        block.contains(sel::UNRENDERABLE_FIXME_INSTRUCTION),
        "the conflict must render the two-line FIXME, imperative first:\n{block}"
    );
    let cause = block
        .lines()
        .find(|l| l.starts_with(sel::UNRENDERABLE_FIXME_CAUSE_PREFIX))
        .unwrap_or_else(|| panic!("no cause line under the FIXME instruction:\n{block}"));
    // Byte-specified now, where it was two `contains` before. The sentence
    // names which row is the renderer's own: "exclude the other" otherwise
    // points at an action the operator does not have for one of the two,
    // and cannot tell which.
    assert_eq!(
        cause,
        format!(
            "{}these equivalences conflict: \"/var/srv\" = \"{COLLECTED_TARGET}\" and \
             \"/var/srv\" = \"/srv\" (inspectah adds this one itself); exclude the other \
             and rebuild",
            sel::UNRENDERABLE_FIXME_CAUSE_PREFIX
        )
    );
}

/// The attribution is only for the collected-versus-synthesized case. Two
/// collected rows are both the operator's, both excludable, and "keep one
/// and exclude the other" already tells them everything; a note about the
/// renderer there is noise in a build log.
#[test]
fn selinux_conflict_between_two_collected_rows_carries_no_attribution() {
    let block = render_block_text(&sel::snapshot_rules(vec![
        sel::equivalence("/opt/a", "/x"),
        sel::equivalence("/opt/a", "/y"),
    ]));
    let cause = block
        .lines()
        .find(|l| l.starts_with(sel::UNRENDERABLE_FIXME_CAUSE_PREFIX))
        .unwrap_or_else(|| panic!("no cause line under the FIXME instruction:\n{block}"));
    assert_eq!(
        cause,
        format!(
            "{}these equivalences conflict: \"/opt/a\" = \"/x\" and \"/opt/a\" = \"/y\"; \
             keep one and exclude the other, then rebuild",
            sel::UNRENDERABLE_FIXME_CAUSE_PREFIX
        )
    );
}

/// § 4: the Containerfile's header count is decision-bearing rules only.
/// `Unparsed` carries no disposition and is not a decision, so it does not
/// count. Today `containerfile.rs:1446-1449` counts `fcontext_rules.len()`.
#[test]
fn selinux_header_count_excludes_unparsed_rules() {
    const UNPARSED_RAW: &str = "this is not a file_contexts line";
    const HEADER: &str = "# SELinux file contexts (1 custom rule).";

    let with_unparsed = render_block_text(&sel::snapshot_rules(vec![
        sel::label("/opt/a(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::unparsed(UNPARSED_RAW),
    ]));
    // The Unparsed rule must actually have reached the block, or the count
    // below is 1 because the fixture was dropped rather than because the
    // count excludes it.
    assert!(
        with_unparsed.contains(UNPARSED_RAW),
        "the Unparsed rule never reached the block:\n{with_unparsed}"
    );
    assert!(
        with_unparsed.contains(HEADER),
        "one decision-bearing rule and one Unparsed must count 1:\n{with_unparsed}"
    );

    // Paired: the same count from a fixture with the decision-bearing rule
    // alone, so the assertion above is about the Unparsed rule and not about
    // the header's wording.
    let without = render_block_text(&sel::snapshot_rules(vec![sel::label(
        "/opt/a(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert!(
        without.contains(HEADER),
        "the one-rule header is not the text this test thinks:\n{without}"
    );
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
    let block = render_block_text(&listed);
    let note_at = block
        .lines()
        .position(|l| l == sel::SEMANAGE_LIST_NOTE)
        .unwrap_or_else(|| panic!("a SemanageList snapshot must carry the caveat:\n{block}"));
    let first_rule_at = block
        .lines()
        .position(|l| l.starts_with("spec="))
        .unwrap_or_else(|| panic!("no rule rendered in:\n{block}"));
    assert!(
        note_at < first_rule_at,
        "the caveat must precede the first rule:\n{block}"
    );

    let stored = sel::snapshot(rules(), FcontextSource::PolicyStore, Vec::new());
    let stored_block = render_block_text(&stored);
    assert!(
        !stored_block.contains("# NOTE:"),
        "a PolicyStore snapshot must carry no order caveat:\n{stored_block}"
    );
}

// --- Operand validation: one case per forbidden byte per operand kind -------

/// The three bytes single quotes do not make inert (Global Constraints,
/// § 3.1 rule 4). Named so the three cases below read as one rule.
const UNQUOTABLE_BYTES: &[(&str, &str)] = &[("apostrophe", "'"), ("newline", "\n"), ("nul", "\0")];

#[test]
fn selinux_unquotable_bytes_reject_every_operand_kind() {
    for (name, byte) in UNQUOTABLE_BYTES {
        let spec = format!("/tmp/a{byte}b");

        // A label `spec`.
        assert_rejected(
            &sel::snapshot_rules(vec![sel::label(&spec, FcontextFileType::All, HTTPD_TYPE)]),
            &spec,
            &format!("label spec with {name}"),
        );
        // An equivalence `subject`.
        assert_rejected(
            &sel::snapshot_rules(vec![sel::equivalence(&spec, "/srv")]),
            &spec,
            &format!("equivalence subject with {name}"),
        );
        // An equivalence `labeled_like`.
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

/// A rejected rule renders the two-line FIXME, imperative first, and no
/// command of any kind.
fn assert_rejected(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
    offending: &str,
    case: &str,
) {
    let block = render_block_text(snap);
    let expected = sel::unrenderable_fixme(offending);
    let joined = expected.join("\n");
    assert!(
        block.contains(&joined),
        "{case}: the two-line FIXME is missing or out of order.\nexpected:\n{joined}\ngot:\n{block}"
    );
    for run in sel::block_runs(snap) {
        assert!(
            !run.command.contains("semanage fcontext"),
            "{case}: a rejected rule rendered a command:\n{}",
            run.rendered
        );
    }
}

#[test]
fn selinux_shell_looking_operands_reach_only_comment_lines() {
    let snap = sel::snapshot_rules(vec![
        sel::equivalence("/tmp/$(id)", "/tmp"),
        sel::equivalence("/srv;rm -rf /", "/srv"),
    ]);
    let block = render_block_text(&snap);
    // Both operands fail § 3.1 rule 4 for an equivalence — `(`/`)` on the
    // first, whitespace on the second — so each must reach the Containerfile
    // through the two-line FIXME and nothing else.
    for operand in ["/tmp/$(id)", "/srv;rm -rf /"] {
        assert_rejected(&snap, operand, operand);
    }
    for operand in ["/tmp/$(id)", "/srv;rm -rf /"] {
        let carriers: Vec<&str> = block.lines().filter(|l| l.contains(operand)).collect();
        assert!(
            !carriers.is_empty(),
            "the block must report {operand:?} somewhere:\n{block}"
        );
        for line in carriers {
            assert!(
                line.trim_start().starts_with('#'),
                "{operand:?} reached a non-comment line: {line:?}"
            );
        }
    }
    for run in sel::block_runs(&snap) {
        assert!(
            !run.command.contains(";rm"),
            "a RUN carries a command separator from an operand:\n{}",
            run.rendered
        );
    }
}

// --- § 8.9's self-check on the whole-body comparison ------------------------

#[test]
fn selinux_whole_body_comparison_rejects_the_round_2_echo_diagnostic() {
    let snap = sel::snapshot_rules(vec![sel::equivalence("/var/srv", "/srv")]);
    let rendered = sel::block_runs(&snap)
        .into_iter()
        .map(|r| r.rendered)
        .find(|r| r.contains("-a -e"))
        .unwrap_or_else(|| panic!("the fixture rendered no equivalence RUN"));

    let expected = sel::rule2_rendered("/var/srv", "/srv");
    let round2 = sel::rule2_rendered_round2_echo("/var/srv", "/srv");

    // The positive half: the renderer emits the printf form.
    assert_eq!(rendered, expected);
    // The self-check: the comparison above is one a double-quoted `echo`
    // diagnostic fails, so passing it says something.
    assert_ne!(
        expected, round2,
        "the substitution left the body unchanged, so the comparison proves nothing"
    );
    assert_ne!(rendered, round2);
}

// --- The install precondition, four cases -----------------------------------

#[test]
fn selinux_install_precondition_renders_for_an_fcontext_rule_alone() {
    let snap = sel::snapshot_rules(vec![sel::label(
        "/opt/a(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    assert_precondition_present(&snap, "spec=");
}

#[test]
fn selinux_install_precondition_renders_for_a_port_label_alone() {
    // `RUN semanage port -a` shipped at 6e8a52b1 with the identical defect,
    // so a snapshot with no fcontext rule at all still needs the line.
    let snap = sel::snapshot(
        Vec::new(),
        FcontextSource::PolicyStore,
        vec![sel::port_label("ssh_port_t", "tcp", "2222")],
    );
    assert_precondition_present(&snap, "RUN semanage port -a");
}

/// A port label excluded in refine renders neither its `semanage port` line
/// nor the precondition that installs `semanage` for it. The included case
/// is the paired positive, and the mixed case keeps the install for the label
/// that still renders.
#[test]
fn selinux_port_label_disposition_gates_the_line_and_the_precondition() {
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
    const EXCLUDED_LINE: &str = "RUN semanage port -a -t http_port_t -p tcp 8443";
    const INCLUDED_LINE: &str = "RUN semanage port -a -t ssh_port_t -p tcp 2222";

    // Included: the line and the precondition both render.
    let included = render(vec![sel::port_label("ssh_port_t", "tcp", "2222")]);
    assert!(included.contains(INCLUDED_LINE), "{included}");
    assert!(included.contains(sel::SEMANAGE_PACKAGE), "{included}");

    // Excluded alone: no port line, no precondition, no port-label count.
    let excluded = render(vec![excluded_label()]);
    assert!(
        !excluded.contains("semanage port"),
        "an excluded port label rendered its command:\n{excluded}"
    );
    assert!(
        !excluded.contains(sel::SEMANAGE_PACKAGE),
        "an excluded port label pulled in the precondition:\n{excluded}"
    );
    assert!(
        !excluded.contains("port label(s) detected"),
        "an excluded port label was counted:\n{excluded}"
    );

    // Mixed: the included label renders with its precondition; the excluded
    // one does not, and the count names only what the block carries.
    let mixed = render(vec![
        sel::port_label("ssh_port_t", "tcp", "2222"),
        excluded_label(),
    ]);
    assert!(mixed.contains(INCLUDED_LINE), "{mixed}");
    assert!(
        !mixed.contains(EXCLUDED_LINE),
        "the excluded label rendered beside the included one:\n{mixed}"
    );
    assert_precondition_present(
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
    assert!(
        mixed.contains("# 1 custom SELinux port label(s) detected"),
        "{mixed}"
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
/// install, the rejected one renders its FIXME and no command. A
/// precondition that looked only at the first label would install nothing
/// for `[rejected, valid]`.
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
        assert_precondition_present(&snap, VALID);
    }
}

#[test]
fn selinux_install_precondition_absent_without_rules_or_port_labels() {
    // The fixture `containerfile.rs`'s section-ordering test uses: a block
    // that renders for FIPS alone, with no rule and no port label.
    let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
    snap.selinux = Some(inspectah_core::types::selinux::SelinuxSection {
        fips_mode: true,
        ..Default::default()
    });
    let block = render_block_text(&snap);

    // Paired positive: the same three lines, from the same renderer, on a
    // fixture that does carry a rule. Without it this test would hold against
    // a renderer that never emits the precondition at all.
    let with_rule = render_block_text(&sel::snapshot_rules(vec![sel::label(
        "/opt/a(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    for line in sel::INSTALL_PRECONDITION {
        assert!(
            with_rule.contains(line),
            "the precondition line {line:?} never renders at all:\n{with_rule}"
        );
        assert!(
            !block.contains(line),
            "a block with neither a rule nor a port label emitted {line:?}:\n{block}"
        );
    }
}

/// The precondition installs the tool the emitted commands need, and sits
/// immediately before the first of them. A block whose every rule failed
/// validation emits comments and no command, so there is nothing to install
/// for and nothing to sit before.
#[test]
fn selinux_install_precondition_absent_when_every_rule_is_unrenderable() {
    let unrenderable = sel::snapshot_rules(vec![
        sel::label("/tmp/it's", FcontextFileType::All, HTTPD_TYPE),
        sel::equivalence("/srv;rm -rf /", "/srv"),
    ]);
    let block = render_block_text(&unrenderable);
    assert!(
        block.contains(sel::UNRENDERABLE_FIXME_INSTRUCTION),
        "the fixture must actually reject its rules, or this proves nothing:\n{block}"
    );
    for run in sel::block_runs(&unrenderable) {
        assert!(
            !run.command.contains("semanage fcontext"),
            "a rejected rule rendered a command:\n{}",
            run.rendered
        );
    }
    for line in sel::INSTALL_PRECONDITION {
        assert!(
            !block.contains(line),
            "a block with no emitted semanage command carries {line:?}:\n{block}"
        );
    }

    // Paired positive: one of the same rules made renderable, same renderer.
    let renderable = render_block_text(&sel::snapshot_rules(vec![sel::label(
        "/tmp/ok",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    for line in sel::INSTALL_PRECONDITION {
        assert!(
            renderable.contains(line),
            "the precondition line {line:?} never renders at all:\n{renderable}"
        );
    }
}

#[test]
fn selinux_install_precondition_is_never_folded_into_the_package_list() {
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};

    let mut snap = sel::snapshot_rules(vec![sel::label(
        "/opt/a(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "appstream".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        ..Default::default()
    });

    let output = containerfile::render_containerfile(&snap, None, None);
    let active: Vec<&str> = output
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter(|l| l.contains(sel::SEMANAGE_PACKAGE))
        .collect();
    assert_eq!(
        active,
        vec![sel::INSTALL_PRECONDITION[2]],
        "semanage's package belongs to exactly one active line, its own RUN, and \
         never to the package set the refine UI presented for decision"
    );
    assert!(
        output.contains("RUN dnf install -y \\"),
        "the fixture must render a package install block, or the check above is vacuous"
    );
}

/// The three precondition lines render once, in order, ahead of the block's
/// first `semanage` command, and carry no `--enablerepo`.
fn assert_precondition_present(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
    first_semanage_prefix: &str,
) {
    let block = render_block_text(snap);
    let joined = sel::INSTALL_PRECONDITION.join("\n");
    assert!(
        block.contains(&joined),
        "the precondition's three lines are missing or out of order.\nexpected:\n{joined}\ngot:\n{block}"
    );
    assert_eq!(
        block.matches(sel::INSTALL_PRECONDITION[2]).count(),
        1,
        "the install RUN renders exactly once:\n{block}"
    );

    let lines: Vec<&str> = block.lines().collect();
    let install_at = lines
        .iter()
        .position(|l| *l == sel::INSTALL_PRECONDITION[2])
        .expect("the install RUN is present");
    let first_semanage_at = lines
        .iter()
        .position(|l| l.starts_with(first_semanage_prefix))
        .unwrap_or_else(|| panic!("no line starting {first_semanage_prefix:?} in:\n{block}"));
    assert!(
        install_at < first_semanage_at,
        "the precondition must precede the first semanage command:\n{block}"
    );

    // `policycoreutils-python-utils` is in AppStream; Task 17's CRB rule puts
    // `--enablerepo` on every other `dnf ... install -y` and must not reach it.
    assert!(
        !lines[install_at].contains("--enablerepo"),
        "the precondition carries --enablerepo: {}",
        lines[install_at]
    );
}

// --- Fix round 1: the operand positions and paths the first suite missed ----

use inspectah_core::types::selinux::{FcontextRule, SelinuxContext};

fn context_of(type_: &str, user: &str, level: Option<&str>) -> SelinuxContext {
    SelinuxContext {
        user: user.into(),
        role: "object_r".into(),
        type_: type_.into(),
        level: level.map(|l| l.to_string()),
    }
}

/// `-t`, `-s` and `-r` are the only operands the emitted command carries
/// **unquoted**, so the bare-token check, and no quoting, is what keeps them
/// inert. Nothing in the first suite reached it: every fixture's context was
/// `httpd_sys_content_t` / `system_u` / `s0`, all of which pass.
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
        let offending = match *field {
            "type" => *type_,
            "user" => *user,
            _ => level.expect("the level case carries one"),
        };
        let snap = sel::snapshot_rules(vec![sel::label_with(
            SPEC,
            FcontextFileType::All,
            context_of(type_, user, *level),
        )]);
        assert_rejected(&snap, offending, &format!("hostile {field}"));
    }

    // Paired positive: the same three fields, carrying values that pass,
    // render the command. Without it the rejections above would hold against
    // a renderer that refuses every context.
    let ok = sel::snapshot_rules(vec![sel::label_with(
        SPEC,
        FcontextFileType::All,
        context_of(HTTPD_TYPE, "user_u", Some("s0-s0:c0")),
    )]);
    assert_eq!(
        rendered_runs(&ok),
        vec![
            install_run(),
            sel::rule1_rendered(SPEC, "", "-r s0-s0:c0 -s user_u -t httpd_sys_content_t"),
        ]
    );
}

/// An excluded rule is a rule the user removed in the refine UI. Nothing in
/// the first suite used one, so a renderer that ignored the disposition
/// passed all 36 tests. § 4's aggregate row makes exclusion the normal
/// outcome of hosts disagreeing, so this is the common path.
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
        vec![install_run(), sel::rule1_rendered(INCLUDED, "", HTTPD_ARGS),],
        "an excluded rule renders no command"
    );
    let block = render_block_text(&mixed);
    assert!(
        !block.contains(EXCLUDED),
        "an excluded rule reached the block, in a comment or otherwise:\n{block}"
    );
    assert!(
        block.contains("# SELinux file contexts (1 custom rule)."),
        "the count must exclude it too:\n{block}"
    );

    // Excluded-only: the section carries no fcontext content at all, so the
    // install precondition has nothing to install for.
    let only_excluded = sel::snapshot_rules(vec![excluded_rule(EXCLUDED)]);
    let output = containerfile::render_containerfile(&only_excluded, None, None);
    assert!(!output.contains(EXCLUDED), "excluded-only:\n{output}");
    for line in sel::INSTALL_PRECONDITION {
        assert!(
            !output.contains(line),
            "excluded-only emitted {line:?}:\n{output}"
        );
    }
}

/// The synthesis fires on a top-level boundary, not a string prefix: `/srv`
/// itself and `/srv(/.*)?` need the equivalence, `/srvbackup` does not. Every
/// fixture in the first suite used `/srv/...`, so `starts_with` would have
/// passed all of them while giving a `/srvbackup` host a spurious
/// equivalence and the install precondition that comes with it.
#[test]
fn selinux_synthesis_fires_on_a_top_level_boundary_only() {
    let cases: &[(&str, bool)] = &[
        ("/srv", true),
        ("/srv(/.*)?", true),
        ("/srv/www(/.*)?", true),
        ("/srvbackup/data(/.*)?", false),
        ("/opt/srv/data(/.*)?", false),
    ];
    for (spec, expected) in cases {
        let snap = sel::snapshot_rules(vec![sel::label(spec, FcontextFileType::All, HTTPD_TYPE)]);
        let emitted = rendered_runs(&snap).iter().any(|r| r.contains("-a -e"));
        assert_eq!(emitted, *expected, "{spec}");
    }
}

/// `-e` takes a literal path, so an equivalence operand refuses the regex
/// characters; a label `spec` is a regex and keeps them. The backslash is the
/// one § 3.1 rule 4 gives a reason for: the subject reaches `awk -v s=`,
/// which escape-processes its assignment value, so a surviving backslash
/// would compare a different string at build time with no diagnostic.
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
            vec![install_run(), sel::rule1_rendered(&operand, "", HTTPD_ARGS)],
            "a label spec keeps its {name}"
        );
    }
}

/// A space in a label spec defeats the build-time guard: `awk` splits the
/// target's listing on one space where the collector splits on two or more,
/// so the subject column is read short, `grep -qxF` does not match, and the
/// rule proceeds to a `semanage fcontext -d` that deletes the equivalence.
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

/// Two collected rows claiming one subject. The first suite reached the
/// collected-versus-synthesized fold only, so the collected-versus-collected
/// arm was never taken.
#[test]
fn selinux_two_collected_rows_with_one_subject_dedup_or_conflict() {
    let identical = sel::snapshot_rules(vec![
        sel::equivalence("/a", "/b"),
        sel::equivalence("/a", "/b"),
    ]);
    assert_eq!(
        rendered_runs(&identical),
        vec![install_run(), sel::rule2_rendered("/a", "/b")],
        "two identical rows are one equivalence"
    );

    let differing = sel::snapshot_rules(vec![
        sel::equivalence("/a", "/b"),
        sel::equivalence("/a", "/c"),
    ]);
    for run in sel::block_runs(&differing) {
        assert!(
            !run.rendered.contains("-a -e"),
            "two rows claiming /a must emit no equivalence RUN:\n{}",
            run.rendered
        );
    }
    let block = render_block_text(&differing);
    let cause = block
        .lines()
        .find(|l| l.starts_with(sel::UNRENDERABLE_FIXME_CAUSE_PREFIX))
        .unwrap_or_else(|| panic!("no cause line:\n{block}"));
    assert!(
        cause.contains("\"/b\""),
        "cause names no first target: {cause}"
    );
    assert!(
        cause.contains("\"/c\""),
        "cause names no second target: {cause}"
    );
}

/// A collected row mapping the other direction is a conflict whether or not
/// anything triggers the synthesis: `/srv` is a symlink to
/// `/var/srv` on the image, so the row inverts the base's own layout and is
/// wrong on its own terms.
#[test]
fn selinux_reversed_equivalence_is_a_conflict_with_or_without_a_srv_rule() {
    let cases: Vec<(&str, Vec<FcontextRule>)> = vec![
        ("alone", vec![sel::equivalence("/srv", "/var/srv")]),
        (
            "with a /srv rule",
            vec![
                sel::equivalence("/srv", "/var/srv"),
                sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            ],
        ),
    ];
    for (case, rules) in cases {
        let snap = sel::snapshot_rules(rules);
        for run in sel::block_runs(&snap) {
            assert!(
                !run.rendered.contains("-a -e"),
                "{case}: a reversed row must emit no equivalence RUN:\n{}",
                run.rendered
            );
        }
        let block = render_block_text(&snap);
        assert!(
            block.contains(sel::UNRENDERABLE_FIXME_INSTRUCTION),
            "{case}: no FIXME:\n{block}"
        );
        // The FIXME has to be the conflict's, not an operand rejection or any
        // other unrenderable cause, and it has to name both directions.
        let cause = block
            .lines()
            .find(|l| l.starts_with(sel::UNRENDERABLE_FIXME_CAUSE_PREFIX))
            .unwrap_or_else(|| panic!("{case}: no cause line:\n{block}"));
        assert!(
            cause.contains("these equivalences conflict"),
            "{case}: the FIXME is not the conflict's: {cause}"
        );
        assert!(
            cause.contains("\"/srv\"") && cause.contains("\"/var/srv\""),
            "{case}: the cause names neither direction: {cause}"
        );
    }
}

/// Measured on rhel9/rhel-bootc:9.8: once `/var/srv = /srv` is in the store,
/// `semanage fcontext -a` **and** `-m` refuse a spec under `/var/srv`, and
/// rule 1 has no `|| true` after the `-m`, so the build dies. It dies because
/// of an equivalence this block added two lines earlier, so the renderer
/// refuses the rule and hands the operator the rewritten spec instead.
#[test]
fn selinux_rule_under_an_emitted_equivalence_subject_is_refused() {
    const UNDER: &str = "/var/srv/data(/.*)?";
    const REWRITTEN: &str = "/srv/data(/.*)?";
    let snap = sel::snapshot_rules(vec![
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE),
    ]);
    let block = render_block_text(&snap);
    assert!(
        block.contains("-a -e"),
        "the equivalence must be emitted, or there is no collision to refuse:\n{block}"
    );
    for run in sel::block_runs(&snap) {
        assert!(
            !run.rendered.contains(UNDER),
            "the colliding rule rendered a command:\n{}",
            run.rendered
        );
    }
    let cause = block
        .lines()
        .find(|l| l.starts_with(sel::UNRENDERABLE_FIXME_CAUSE_PREFIX))
        .unwrap_or_else(|| panic!("no cause line:\n{block}"));
    assert!(cause.contains(UNDER), "cause names no spec: {cause}");
    assert!(
        cause.contains(REWRITTEN),
        "cause does not hand over the rewritten spec: {cause}"
    );

    // Paired positive: without an emitted equivalence the same rule renders.
    let alone = sel::snapshot_rules(vec![sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE)]);
    assert_eq!(
        rendered_runs(&alone),
        vec![install_run(), sel::rule1_rendered(UNDER, "", HTTPD_ARGS)],
    );
}

/// `selinux_no_restorecon_outside_the_comment_sentence` skips comment lines,
/// and the line this task removed (`# RUN restorecon -Rv /`) was a comment,
/// so restoring it verbatim would pass. This collects every carrier, comment
/// or not, over the block layouts that test's one fixture never produces.
#[test]
fn selinux_restorecon_appears_only_in_its_three_known_sentences() {
    const KNOWN: &[&str] = &[
        "# a rule only needs to be in the policy store: no restorecon at build time. Each",
        "# labels it arrived with; run restorecon -R on it before starting the services",
        sel::UNRENDERABLE_FIXME_INSTRUCTION,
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
        for line in render_block_text(&snap).lines() {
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
    // The distinct set, not the count: the two count-paragraph lines render
    // together in four of the five fixtures and satisfy a count on their own,
    // leaving the FIXME's carrier unvisited.
    for known in KNOWN {
        assert!(
            seen.iter().any(|s| s == known),
            "no fixture reached the carrier {known:?}, so it is unchecked"
        );
    }
}

// --- Fix round 2: the cause line's own text, and the collision's boundaries -

/// The § 5.6 ruling says the cause line must identify the rule and name every
/// failing operand with its reason. `assert_rejected` compares a substring
/// that ends at the first Debug-quoted operand, so none of that is visible to
/// it: reverting the cause to the first operand alone passes all of those
/// assertions. These are whole-line, and the text is transcribed here rather
/// than built from the renderer's own constants, which would make them a
/// can't-fail form.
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
            "#   the collected rule could not be rendered: \"t`c6_exec`\" (type: it is not a bare token); the rule labels \"/opt/tokens(/.*)?\" as type \"t`c6_exec`\"",
        ),
        (
            "a spec carrying an apostrophe, with a good type",
            sel::label(BAD_SPEC, FcontextFileType::All, HTTPD_TYPE),
            "#   the collected rule could not be rendered: \"/tmp/a'b\" (spec: it carries an apostrophe or a control character); the rule labels \"/tmp/a'b\" as type \"httpd_sys_content_t\"",
        ),
        (
            "both the spec and the type",
            sel::label_with(
                BAD_SPEC,
                FcontextFileType::All,
                context_of(BAD_TYPE, "system_u", Some("s0")),
            ),
            "#   the collected rule could not be rendered: \"/tmp/a'b\" (spec: it carries an apostrophe or a control character), \"t`c6_exec`\" (type: it is not a bare token); the rule labels \"/tmp/a'b\" as type \"t`c6_exec`\"",
        ),
        (
            "an unlabel, whose identity reads differently",
            sel::unlabel(SPACED, FcontextFileType::All),
            "#   the collected rule could not be rendered: \"/tmp/b c\" (spec: it carries whitespace); the rule unlabels \"/tmp/b c\"",
        ),
        (
            "an equivalence operand that is a regex",
            sel::equivalence("/var/other", "/tmp/$(id)"),
            "#   the collected rule could not be rendered: \"/tmp/$(id)\" (labeled_like: it carries a regex character, and -e takes a literal path); the rule maps \"/var/other\" to \"/tmp/$(id)\"",
        ),
    ];

    for (case, rule, expected) in cases {
        let block = render_block_text(&sel::snapshot_rules(vec![rule]));
        let cause = block
            .lines()
            .find(|l| l.starts_with(sel::UNRENDERABLE_FIXME_CAUSE_PREFIX))
            .unwrap_or_else(|| panic!("{case}: no cause line in:\n{block}"));
        assert_eq!(cause, expected, "{case}");
    }
}

/// An equivalence the block does not emit must not refuse anything. The
/// collision rule reads the helper's emission state, so a conflict, an
/// excluded row, or an unrenderable row leaves rules under its subject alone.
#[test]
fn selinux_an_unemitted_equivalence_refuses_nothing() {
    const UNDER: &str = "/var/srv/data(/.*)?";
    let under_renders = |case: &str, rules: Vec<FcontextRule>| {
        let snap = sel::snapshot_rules(rules);
        let block = render_block_text(&snap);
        assert!(
            !block.contains("-a -e"),
            "{case}: the fixture must emit no equivalence, or it proves nothing:\n{block}"
        );
        assert!(
            block.contains(&sel::rule1_rendered(UNDER, "", HTTPD_ARGS)),
            "{case}: the rule under the subject must still render:\n{block}"
        );
    };

    // A conflict: the collected row and the synthesis disagree, so nothing is
    // added and nothing should be refused.
    under_renders(
        "conflict",
        vec![
            sel::equivalence("/var/srv", "/mnt/data"),
            sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE),
        ],
    );

    // An equivalence the user removed in the refine UI. Without the
    // disposition filter in the helper, this rule loses to a FIXME citing an
    // equivalence that is not in the build.
    under_renders(
        "excluded",
        vec![
            FcontextRule::Equivalence {
                subject: "/var/srv".into(),
                labeled_like: "/srv".into(),
                disposition: Disposition::excluded(),
                aggregate: None,
                values: None,
            },
            sel::label(UNDER, FcontextFileType::All, HTTPD_TYPE),
        ],
    );
}

/// The collision rule uses the § 3.1 boundary, not a string prefix. This is
/// its own call site with its own hazard: `/var/srvbackup` is a different
/// directory, and a FIXME telling the operator to label `/srvbackup/data`
/// would be wrong.
#[test]
fn selinux_collision_stops_at_the_top_level_boundary() {
    const SIBLING: &str = "/var/srvbackup/data(/.*)?";
    let snap = sel::snapshot_rules(vec![
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label(SIBLING, FcontextFileType::All, HTTPD_TYPE),
    ]);
    let block = render_block_text(&snap);
    assert!(
        block.contains("-a -e"),
        "the equivalence must be emitted, or there is no collision rule to bound:\n{block}"
    );
    assert!(
        block.contains(&sel::rule1_rendered(SIBLING, "", HTTPD_ARGS)),
        "a sibling of the equivalence subject must render:\n{block}"
    );
    assert!(
        !block.contains(sel::UNRENDERABLE_FIXME_INSTRUCTION),
        "a sibling of the equivalence subject must not be refused:\n{block}"
    );
}

/// The replay paragraph and the sorted-source caveat describe rule 1
/// commands, so a block whose every label is refused carries neither.
#[test]
fn selinux_a_block_of_refused_labels_carries_no_replay_prose() {
    let snap = sel::snapshot(
        vec![
            sel::equivalence("/var/srv", "/srv"),
            sel::label("/var/srv/data(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        ],
        FcontextSource::SemanageList,
        Vec::new(),
    );
    let block = render_block_text(&snap);
    assert!(
        block.contains("-a -e"),
        "the equivalence must render, or this is the empty-block case:\n{block}"
    );
    assert!(
        !block.contains("spec='"),
        "the label must be refused, or the assertions below prove nothing:\n{block}"
    );
    assert!(
        !block.contains("# Each rule removes its own key"),
        "no rule 1 command renders, so the replay paragraph must be absent:\n{block}"
    );
    assert!(
        !block.contains("# NOTE:"),
        "no rule 1 command renders, so the order caveat must be absent:\n{block}"
    );
}

/// Every fixture that asserts the count has one rule, so `let noun = "rule"`
/// would pass.
#[test]
fn selinux_header_count_is_plural_for_two_rules() {
    let block = render_block_text(&sel::snapshot_rules(vec![
        sel::label("/opt/a(/.*)?", FcontextFileType::All, HTTPD_TYPE),
        sel::label("/opt/b(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]));
    assert!(
        block.contains("# SELinux file contexts (2 custom rules)."),
        "two rules must read plural:\n{block}"
    );
}

/// § 3.1 gives `selinux_equivalences` one job beyond deduplication: the
/// Containerfile, the audit report and the HTML report read it so that a
/// synthesis and a conflict are reported the same way everywhere. After the
/// collision rule the helper can hold a synthesized row the block never
/// emits, so emission is part of what it reports rather than something each
/// consumer re-derives.
#[test]
fn selinux_equivalences_marks_a_synthesis_the_block_never_emits() {
    use inspectah_pipeline::render::selinux::{EquivalenceOrigin, selinux_equivalences};

    let synthesized_of = |entries: &[inspectah_pipeline::render::selinux::Equivalence]| {
        entries
            .iter()
            .find(|e| matches!(e.origin, EquivalenceOrigin::Synthesized { .. }))
            .cloned()
            .unwrap_or_else(|| panic!("the synthesis is not reported at all"))
    };

    // The collected row claims /srv, so the /srv/www label collides with it
    // and is refused. Nothing then needs the /var/srv equivalence, and the
    // block emits none.
    let refused = sel::snapshot_rules(vec![
        sel::equivalence("/srv", "/x"),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]);
    let entry = synthesized_of(&selinux_equivalences(&refused));
    let cause = entry
        .not_emitted
        .as_deref()
        .unwrap_or_else(|| panic!("the helper reports a synthesis the Containerfile never adds"));
    // The cause travels with the fact: this row is the one case the
    // Containerfile is silent about, so a reader of the helper who is handed
    // only "not emitted" has nowhere else to look.
    assert!(
        cause.contains("nothing is left needing it"),
        "the unneeded synthesis must carry its own cause, not just the fact: {cause:?}"
    );
    let block = render_block_text(&refused);
    assert!(
        !block.contains("-a -e '/srv' '/var/srv'"),
        "the Containerfile must agree with the helper:\n{block}"
    );

    // Paired positive: the same label with nothing to collide with. The
    // helper reports the same row, emitted, and the block adds it.
    let emitted = sel::snapshot_rules(vec![sel::label(
        "/srv/www(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]);
    let entry = synthesized_of(&selinux_equivalences(&emitted));
    assert_eq!(
        entry.not_emitted, None,
        "an unobstructed synthesis is emitted"
    );
    assert!(
        render_block_text(&emitted).contains("-a -e '/srv' '/var/srv'"),
        "the Containerfile must agree with the helper"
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
use inspectah_pipeline::render::selinux::selinux_equivalences;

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

/// A snapshot whose `/srv/www` label collides with a collected `/srv`
/// equivalence, so the label is refused and nothing is left needing the
/// synthesized `/var/srv = /srv`. The Containerfile says nothing at all about
/// that row, which makes the reports its only surface.
fn unneeded_synthesis_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    sel::snapshot_rules(vec![
        sel::equivalence("/srv", "/x"),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ])
}

/// The same label with nothing to collide with: the synthesis is needed and
/// the block adds it.
fn needed_synthesis_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    sel::snapshot_rules(vec![sel::label(
        "/srv/www(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )])
}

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
const ADD_EQUAL: &str = "-a -e '/srv' '/var/srv'";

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
        md.contains(&sel::rule1_rendered("/opt/app(/.*)?", "", HTTPD_ARGS)),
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
    assert!(
        render_block_text(&snap).contains("# SELinux file contexts (2 custom rules)."),
        "the Containerfile introduces the two rules it carries"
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

/// The one case the Containerfile is silent about. The audit is the only
/// surface in the product that can report it, so a row reported without its
/// cause loses the fact entirely.
#[test]
fn audit_reports_a_synthesis_the_block_never_adds() {
    let md = audit::render_audit(&unneeded_synthesis_snapshot(), &Default::default());
    assert!(
        md.contains("not applied") && md.contains("nothing is left needing it"),
        "an unemitted synthesis must be reported as not applied, with its cause:\n{md}"
    );
    assert!(
        !render_block_text(&unneeded_synthesis_snapshot()).contains(ADD_EQUAL),
        "the premise of this case is that the block adds nothing"
    );

    // Paired positive: the same synthesis with a surviving trigger is
    // reported as the command the block runs, and carries no cause.
    let applied = audit::render_audit(&needed_synthesis_snapshot(), &Default::default());
    assert!(
        applied.contains(ADD_EQUAL),
        "an emitted synthesis must be reported as the command it is:\n{applied}"
    );
    assert!(
        !applied.contains("nothing is left needing it"),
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
fn report_html_marks_an_unemitted_synthesized_row_as_not_applied() {
    let html = html_of(&unneeded_synthesis_snapshot());
    assert!(
        html.contains("not applied") && html.contains("nothing is left needing it"),
        "an unemitted synthesis must read as not applied, with its cause:\n{html}"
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
/// That makes the opening sentence a claim about a block that replays
/// nothing unless it branches.
#[test]
fn readme_does_not_claim_a_replay_when_every_rule_was_excluded() {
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
        !all_excluded.contains("The Containerfile replays"),
        "nothing is replayed here, so the README must not say anything is:\n{all_excluded}"
    );

    // Paired: one included rule and the sentence flips back.
    let some_included = readme::render_readme(&sel::snapshot_rules(vec![
        excluded_label("/opt/shared", Some(contested_prevalence())),
        sel::label("/opt/app(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ]));
    assert!(
        some_included.contains("The Containerfile replays")
            && !some_included.contains("None of this host's"),
        "one included rule is a replay:\n{some_included}"
    );
}

/// Two of the FIXMEs a rule can produce are printed by the build, not written
/// into the Containerfile: rule 1's equivalence-subject skip and its
/// listing-failure branch both run against the target's own policy. An
/// operator told to grep the Containerfile and nothing else misses them.
#[test]
fn readme_points_at_the_build_output_as_well_as_the_containerfile() {
    let md = readme::render_readme(&sel::snapshot_rules(vec![sel::label(
        "/opt/app(/.*)?",
        FcontextFileType::All,
        HTTPD_TYPE,
    )]));
    assert!(
        md.contains("the build output can print FIXMEs the Containerfile does not contain"),
        "grepping the Containerfile alone does not find the build-time FIXMEs:\n{md}"
    );

    // Paired absence: the all-excluded wording has no replay and so no
    // build-time check to warn about.
    let all_excluded = readme::render_readme(&sel::snapshot_rules(vec![excluded_label(
        "/opt/shared",
        Some(contested_prevalence()),
    )]));
    assert!(
        !all_excluded.contains("the build output can print FIXMEs"),
        "nothing runs at build time here:\n{all_excluded}"
    );
}

// ---- The helper and the block cannot drift apart --------------------------

/// Every equivalence the helper reports as emitted is an `-a -e` the block
/// renders, and there are no others. Nothing else pins the two together, and
/// the drift between them is what put a cause on the helper's rows in the
/// first place.
#[test]
fn emitted_equivalences_match_the_blocks_add_equal_commands() {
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
            "an /opt rule, which triggers no synthesis",
            sel::snapshot_rules(vec![sel::label(
                "/opt/app(/.*)?",
                FcontextFileType::All,
                HTTPD_TYPE,
            )]),
        ),
        ("one /srv rule", needed_synthesis_snapshot()),
        (
            "two /srv rules, one synthesis between them",
            sel::snapshot_rules(vec![
                sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
                sel::label("/srv/data(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            ]),
        ),
        (
            "a collected /var/srv = /srv plus the synthesis",
            sel::snapshot_rules(vec![
                sel::equivalence("/var/srv", "/srv"),
                sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            ]),
        ),
        (
            "a conflicting collected /var/srv",
            sel::snapshot_rules(vec![
                sel::equivalence("/var/srv", "/opt/srv"),
                sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
            ]),
        ),
        (
            "an equivalence operand that fails validation",
            sel::snapshot_rules(vec![sel::equivalence("/opt/a(b)", "/opt/b")]),
        ),
        (
            "a synthesis nothing is left needing",
            unneeded_synthesis_snapshot(),
        ),
    ];

    for (name, snap) in cases {
        let emitted = selinux_equivalences(snap)
            .iter()
            .filter(|e| e.not_emitted.is_none())
            .count();
        let block = render_block_text(snap);
        let rendered = block.matches("semanage fcontext -a -e ").count();
        assert_eq!(
            emitted, rendered,
            "the helper and the block disagree for {name}: the helper reports {emitted} \
             emitted equivalence(s) and the block renders {rendered} `-a -e`:\n{block}"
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
const AUDIT_FCONTEXT_INTRO: &str = "What the Containerfile's SELinux block does with each rule. The rules it replays are steps of `selinux/apply-file-contexts.sh`, which the block copies into the build and runs once.";

/// The § 5.1 host rule's two rows, as the reports name them.
const SYNTHESIS_ROW: &str = "/var/srv = /srv";
const SYNTHESIS_DISPOSITION: &str = "synthesized by inspectah: /srv is a symlink to /var/srv on this base and the policy has no /var/srv alias; applied";
const HOST_RULE_ROW: &str = "/srv/www(/.*)? -> httpd_sys_content_t";

/// The conflict fixture's rows. The collected row claims `/var/srv` and the
/// synthesis claims it too, so neither is added and the cause names both.
const CONFLICT_ROW: &str = "/var/srv = /opt/srv";
const CONFLICT_DISPOSITION: &str = "not applied: these equivalences conflict: \"/var/srv\" = \"/opt/srv\" and \"/var/srv\" = \"/srv\" (inspectah adds this one itself); exclude the other and rebuild";

/// A collected `/var/srv = /opt/srv` against the synthesized `/var/srv =
/// /srv`. § 4 asks for conflict rows to be marked, and no other test in this
/// file renders one on a report surface.
fn conflict_snapshot() -> inspectah_core::snapshot::InspectionSnapshot {
    sel::snapshot_rules(vec![
        sel::equivalence("/var/srv", "/opt/srv"),
        sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD_TYPE),
    ])
}

#[test]
fn audit_fcontext_section_matches_its_transcription_whole() {
    let host_rule = sel::rule1_rendered("/srv/www(/.*)?", "", HTTPD_ARGS);

    let expected_spec_fixture = format!(
        "#### File Context Rules\n\
         \n\
         {AUDIT_FCONTEXT_INTRO}\n\
         \n\
         **`{SYNTHESIS_ROW}`** ({SYNTHESIS_DISPOSITION})\n\
         \n\
         ```sh\n{}\n```\n\
         \n\
         **`{HOST_RULE_ROW}`** (applied)\n\
         \n\
         ```sh\n{host_rule}\n```",
        sel::rule2_rendered("/var/srv", "/srv")
    );
    assert_eq!(
        audit_fcontext_section(&audit::render_audit(&host_snapshot(), &Default::default())),
        expected_spec_fixture
    );

    let expected_conflict = format!(
        "#### File Context Rules\n\
         \n\
         {AUDIT_FCONTEXT_INTRO}\n\
         \n\
         **`{CONFLICT_ROW}`** ({CONFLICT_DISPOSITION})\n\
         \n\
         **`{HOST_RULE_ROW}`** (applied)\n\
         \n\
         ```sh\n{host_rule}\n```"
    );
    assert_eq!(
        audit_fcontext_section(&audit::render_audit(
            &conflict_snapshot(),
            &Default::default()
        )),
        expected_conflict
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
    let host_rule = sel::rule1_rendered("/srv/www(/.*)?", "", HTTPD_ARGS);

    let expected_spec_fixture = format!(
        "<h4>File Context Rules</h4>\n<ul>\n{}\n{}\n</ul>",
        row(
            SYNTHESIS_ROW,
            SYNTHESIS_DISPOSITION,
            Some(&sel::rule2_rendered("/var/srv", "/srv"))
        ),
        row(HOST_RULE_ROW, "applied", Some(&host_rule))
    );
    assert_eq!(
        html_fcontext_list(&html_of(&host_snapshot())),
        expected_spec_fixture
    );

    let expected_conflict = format!(
        "<h4>File Context Rules</h4>\n<ul>\n{}\n{}\n</ul>",
        row(CONFLICT_ROW, CONFLICT_DISPOSITION, None),
        row(HOST_RULE_ROW, "applied", Some(&host_rule))
    );
    assert_eq!(
        html_fcontext_list(&html_of(&conflict_snapshot())),
        expected_conflict
    );
}

/// § 3.1 asks the consumers to report a synthesis and a conflict the same way
/// everywhere. The two surfaces built the same parenthetical from the same
/// two clauses in different orders until they shared a formatter, and the
/// whole-surface pins above would both have passed through that divergence
/// if they had been written against the two surfaces separately.
#[test]
fn both_report_surfaces_word_a_row_identically() {
    for snap in [
        host_snapshot(),
        conflict_snapshot(),
        unneeded_synthesis_snapshot(),
    ] {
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

/// The conflict sentence is one string reaching three surfaces. Changing it
/// in `conflict_cause` has to move all three or none, which is the property
/// that makes it safe to change at all, and the reason the attribution went
/// there rather than into the reports.
#[test]
fn the_conflict_sentence_reaches_all_three_surfaces() {
    let snap = conflict_snapshot();
    let cause = CONFLICT_DISPOSITION
        .strip_prefix("not applied: ")
        .expect("the conflict disposition is a not-applied row");

    assert!(
        render_block_text(&snap).contains(cause),
        "the Containerfile's FIXME does not carry {cause:?}"
    );
    assert!(
        audit::render_audit(&snap, &Default::default()).contains(cause),
        "the audit report does not carry {cause:?}"
    );
    assert!(
        html_of(&snap).contains(&html_escape(cause)),
        "the HTML report does not carry {cause:?}"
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
