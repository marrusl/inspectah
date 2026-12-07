//! The image's SELinux mode (SELinux mode and policy spec § 7.1, § 7.3,
//! decisions 13 to 17, 23 and 24; § 9.1 "Mode table").
//!
//! Each row is rendered as `inspectah scan` writes it (`render_all`) and
//! checked on the output contract: the Containerfile's SELinux section,
//! the kargs.d file and the audit report. The comment text is the spec's,
//! written out here rather than read from the renderer. "Never disabled",
//! which runs both export paths, is in the CLI crate's
//! `selinux_never_disabled_test.rs`.

use std::collections::BTreeMap;

use inspectah_core::baseline::{BaseSelinux, BaselineData};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::selinux::{
    HostSelinuxMode, SelinuxBoolean, SelinuxMode, SelinuxModes, SelinuxSection,
};
use inspectah_pipeline::render::configtree::{owed_kernel_arguments, unwritable_kernel_arguments};
use inspectah_pipeline::render::render_all;
use tempfile::TempDir;

use crate::selinux_support as sel;

use Recovery::{DeleteSed, EditSed};
use SelinuxMode::{Disabled, Enforcing, Permissive};

/// The banner of the section the mode lines are written in.
const SECURITY_HEADER: &str = "# === Security & Access Control ===";

/// Where the export stages the kernel arguments file.
const KARGS_FILE: &str = "config/usr/lib/bootc/kargs.d/inspectah-migrated.toml";

/// § 7.3 "Permissive host", verbatim.
const PERMISSIVE_PARAGRAPH: &[&str] = &[
    "# SELinux mode: the source host booted permissive, so this image does too.",
    "# Enforcing is the default on RHEL and Fedora. Permissive logs what SELinux",
    "# would deny and allows it, so an application that needs a denied access",
    "# keeps working. To return to enforcing, run the workload on this image and",
    "# list its denials with `ausearch -m AVC -ts boot` (audit package).",
    "# Fix each with a boolean, a file",
    "# context or a policy module, then delete the sed line below and rebuild.",
    "# That reaches only hosts that have not edited their own /etc/selinux/config",
    "# or set enforcing=0 themselves, so check getenforce after the reboot.",
];

/// § 7.3 "Disabled host", verbatim; the permissive paragraph follows it
/// from its second line.
const DISABLED_PARAGRAPH: &[&str] = &[
    "# SELinux mode: the source host booted with SELinux disabled. This image",
    "# boots permissive instead. Never set it to disabled: bootc then stores the",
    "# image's own files without labels, and a host cannot relabel /usr.",
    "# Files written while SELinux was off have no label, or the wrong one",
    "# (default_t). Relabel data you bring from that host, under /var or restored",
    "# from backup, while this image runs permissive: restorecon -RF /var, or",
    "# only the restored paths. Touching /.autorelabel does not work here; the",
    "# root filesystem is read-only. The longer the host ran disabled, the more",
    "# there is to relabel, and returning to enforcing may not be practical.",
];

/// § 7.3's kernel-argument sentence for a host booted with `enforcing=0`.
const ENFORCING_0_SENTENCE: &str =
    "# The host set enforcing=0 on its kernel command line; this image does not carry it.";

/// The same sentence for `selinux=0` (decision 16).
const SELINUX_0_SENTENCE: &str =
    "# The host set selinux=0 on its kernel command line; this image does not carry it.";

/// The mode `sed`'s own `RUN`, ahead of the policy `RUN`.
fn sed_run(word: &str) -> String {
    format!("RUN sed -i 's/^SELINUX=.*/SELINUX={word}/' /etc/selinux/config")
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

/// A RHEL 10.2 bootc base whose SELinux facts are `selinux`.
fn baseline(selinux: BaseSelinux) -> BaselineData {
    BaselineData {
        image_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        packages: Default::default(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            id: "rhel".into(),
            version_id: "10.2".into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux,
    }
}

fn base_selinux(base: Base) -> Option<BaseSelinux> {
    let configured = match base {
        Base::Configured(mode) => Some(mode),
        Base::Lineless => None,
        Base::Unread => return None,
    };
    Some(BaseSelinux {
        configured,
        policy_type: Some("targeted".into()),
        ..Default::default()
    })
}

/// A snapshot holding the hosts' mode facts, the kernel command line and
/// the base.
fn snapshot(modes: SelinuxModes, cmdline: &str, base: Option<BaseSelinux>) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.selinux = Some(SelinuxSection {
        mode: modes,
        ..Default::default()
    });
    snap.kernel_boot = Some(KernelBootSection {
        cmdline: cmdline.into(),
        ..Default::default()
    });
    snap.baseline = base.map(baseline);
    snap
}

/// One scan export.
struct Export {
    dir: TempDir,
}

impl Export {
    // Reads the export this test just rendered.
    #[allow(clippy::disallowed_methods)]
    fn of(snap: &InspectionSnapshot) -> Self {
        let dir = TempDir::new().expect("tempdir");
        render_all(snap, &RenderContext { target: None }, dir.path()).expect("render");
        Self { dir }
    }

    // Reads the export this test just rendered.
    #[allow(clippy::disallowed_methods)]
    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    fn containerfile(&self) -> String {
        self.read("Containerfile").expect("a Containerfile")
    }

    fn audit(&self) -> String {
        self.read("audit-report.md").expect("an audit report")
    }

    /// The SELinux section's lines, banner excluded; empty when there is
    /// no section.
    fn security(&self) -> Vec<String> {
        self.containerfile()
            .lines()
            .skip_while(|l| *l != SECURITY_HEADER)
            .skip(1)
            .take_while(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// The `kargs` array of the kargs.d file; empty when there is none.
    fn kargs(&self) -> Vec<String> {
        let Some(file) = self.read(KARGS_FILE) else {
            return Vec::new();
        };
        let table: toml::Table = toml::from_str(&file).expect("valid TOML");
        table["kargs"]
            .as_array()
            .expect("a kargs array")
            .iter()
            .map(|v| v.as_str().expect("a string").to_string())
            .collect()
    }
}

/// Whether `lines` holds `block` as consecutive lines.
fn holds_block(lines: &[String], block: &[&str]) -> bool {
    lines
        .windows(block.len())
        .any(|w| w.iter().zip(block).all(|(a, b)| a == b))
}

/// The disabled paragraph, then the permissive one from its second line.
fn relabel_paragraph() -> Vec<&'static str> {
    DISABLED_PARAGRAPH
        .iter()
        .chain(&PERMISSIVE_PARAGRAPH[1..])
        .copied()
        .collect()
}

/// The line of the permissive paragraph that says how to return to
/// enforcing.
const RECOVERY_LINE: usize = 6;

/// The recovery instruction on a base not configured enforcing, in place
/// of [`RECOVERY_LINE`]: deleting the `sed` there would give the image the
/// base's own mode, disabled on a base configured disabled.
const EDIT_SED_RECOVERY: [&str; 2] = [
    "# context or a policy module, then change the sed line below to set",
    "# SELINUX=enforcing and rebuild.",
];

/// How a teaching paragraph says to return to enforcing.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Recovery {
    /// "delete the sed line below": the base is configured enforcing.
    DeleteSed,
    /// "change the sed line below to set SELINUX=enforcing": any other
    /// base.
    EditSed,
}

/// `paragraph` with its recovery line as `recovery` says it.
fn with_recovery(paragraph: &[&'static str], recovery: Recovery) -> Vec<&'static str> {
    let at = paragraph.len() - PERMISSIVE_PARAGRAPH.len() + RECOVERY_LINE;
    match recovery {
        Recovery::DeleteSed => paragraph.to_vec(),
        Recovery::EditSed => paragraph[..at]
            .iter()
            .chain(&EDIT_SED_RECOVERY)
            .chain(&paragraph[at + 1..])
            .copied()
            .collect(),
    }
}

/// Which teaching paragraph a row expects.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Paragraph {
    None,
    Permissive(Recovery),
    Relabel(Recovery),
}

/// One row of the mode table.
struct Row {
    label: &'static str,
    host: HostSelinuxMode,
    cmdline: &'static str,
    base: Base,
    /// The word the `sed` sets, or none.
    sed: Option<&'static str>,
    paragraph: Paragraph,
    /// Further lines the SELinux section must hold.
    comments: &'static [&'static str],
    /// The kargs.d file's whole array.
    kargs: &'static [&'static str],
    /// Text the audit report must hold.
    audit: &'static [&'static str],
    /// Text the audit report must not hold.
    audit_absent: &'static [&'static str],
}

/// The kernel command line of a host with no SELinux argument.
const PLAIN: &str = "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro quiet nosmt=force";

/// The not-read row's label.
const NOT_READ: &str = "- **Mode not read:**";
/// The running-mode row's label.
const RUNNING: &str = "- **Running mode:**";

fn mode_rows() -> Vec<Row> {
    let read_enforcing = host(Some(Enforcing), None, None, Some(Enforcing));
    let unread = HostSelinuxMode::default();
    let nothing_read = |label, base, sed, audit: &'static [&'static str]| Row {
        label,
        host: unread.clone(),
        cmdline: PLAIN,
        base,
        sed,
        paragraph: Paragraph::None,
        comments: &[],
        kargs: &["nosmt=force"],
        audit,
        audit_absent: &["- **Mode:**"],
    };
    vec![
        Row {
            label: "enforcing everywhere",
            host: read_enforcing.clone(),
            cmdline: PLAIN,
            base: Base::Configured(Enforcing),
            sed: None,
            paragraph: Paragraph::None,
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** enforcing"],
            audit_absent: &[NOT_READ, RUNNING],
        },
        Row {
            label: "config permissive",
            host: host(Some(Permissive), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Configured(Enforcing),
            sed: Some("permissive"),
            paragraph: Paragraph::Permissive(DeleteSed),
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** permissive"],
            audit_absent: &[NOT_READ, RUNNING],
        },
        Row {
            label: "config enforcing, enforcing=0",
            host: host(Some(Enforcing), None, Some(false), Some(Permissive)),
            cmdline: "BOOT_IMAGE=/vmlinuz ro quiet enforcing=0 nosmt=force",
            base: Base::Configured(Enforcing),
            sed: Some("permissive"),
            paragraph: Paragraph::Permissive(DeleteSed),
            comments: &[ENFORCING_0_SENTENCE],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** permissive", "enforcing=0"],
            audit_absent: &[NOT_READ, RUNNING],
        },
        Row {
            label: "selinux=0, config enforcing",
            host: host(Some(Enforcing), Some(false), None, Some(Disabled)),
            cmdline: "BOOT_IMAGE=/vmlinuz ro quiet selinux=0 nosmt=force",
            base: Base::Configured(Enforcing),
            sed: Some("permissive"),
            paragraph: Paragraph::Relabel(DeleteSed),
            comments: &[SELINUX_0_SENTENCE],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** disabled"],
            audit_absent: &[NOT_READ, RUNNING],
        },
        Row {
            label: "config disabled",
            host: host(Some(Disabled), None, None, Some(Disabled)),
            cmdline: PLAIN,
            base: Base::Configured(Enforcing),
            sed: Some("permissive"),
            paragraph: Paragraph::Relabel(DeleteSed),
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** disabled"],
            audit_absent: &[NOT_READ, RUNNING],
        },
        Row {
            label: "config enforcing, running permissive",
            host: host(Some(Enforcing), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Configured(Enforcing),
            sed: None,
            paragraph: Paragraph::None,
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &[
                "- **Mode:** enforcing",
                "- **Running mode:** permissive at scan time; the host boots enforcing, and \
                 the image follows the boot mode",
            ],
            audit_absent: &[NOT_READ],
        },
        Row {
            label: "config enforcing, running permissive, base lineless",
            host: host(Some(Enforcing), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Lineless,
            sed: None,
            paragraph: Paragraph::None,
            comments: &[
                "# SELinux mode: this base's /etc/selinux/config sets no SELINUX= mode, so",
                "# the image's mode is not set here. The scanned hosts call for enforcing.",
            ],
            kargs: &["nosmt=force"],
            audit: &[
                "- **Running mode:** permissive at scan time; the host boots enforcing; the \
                 hosts call for enforcing, and the image's mode is not set",
            ],
            audit_absent: &[NOT_READ, "follows the boot mode"],
        },
        Row {
            label: "host enforcing, base permissive",
            host: read_enforcing.clone(),
            cmdline: PLAIN,
            base: Base::Configured(Permissive),
            sed: Some("enforcing"),
            paragraph: Paragraph::None,
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** enforcing"],
            audit_absent: &[NOT_READ, RUNNING],
        },
        nothing_read(
            "nothing read, base enforcing",
            Base::Configured(Enforcing),
            None,
            &[NOT_READ],
        ),
        nothing_read(
            "nothing read, base permissive",
            Base::Configured(Permissive),
            None,
            &[NOT_READ],
        ),
        nothing_read(
            "nothing read, base disabled",
            Base::Configured(Disabled),
            Some("permissive"),
            &[NOT_READ],
        ),
        nothing_read(
            "nothing read, base lineless",
            Base::Lineless,
            None,
            &[NOT_READ],
        ),
        nothing_read("nothing read, no baseline", Base::Unread, None, &[NOT_READ]),
        Row {
            label: "read host, base lineless",
            host: host(Some(Permissive), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Lineless,
            sed: None,
            paragraph: Paragraph::None,
            comments: &[
                "# SELinux mode: this base's /etc/selinux/config sets no SELINUX= mode, so",
                "# the image's mode is not set here. The scanned hosts call for permissive.",
            ],
            kargs: &["nosmt=force"],
            audit: &[
                "- **Base mode not set:**",
                "the hosts call for permissive, and the image's mode is not set",
            ],
            audit_absent: &[NOT_READ, "the image boots"],
        },
        Row {
            label: "host permissive, base permissive",
            host: host(Some(Permissive), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Configured(Permissive),
            sed: None,
            paragraph: Paragraph::None,
            comments: &[
                "# SELinux mode: the source host booted permissive, so this image does too.",
                "# context or a policy module, then set SELINUX=enforcing in",
                "# /etc/selinux/config and rebuild.",
            ],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** permissive"],
            audit_absent: &[NOT_READ],
        },
        Row {
            label: "host permissive, base disabled",
            host: host(Some(Permissive), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Configured(Disabled),
            sed: Some("permissive"),
            paragraph: Paragraph::Permissive(EditSed),
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** permissive"],
            audit_absent: &[NOT_READ],
        },
        Row {
            label: "host disabled, base disabled",
            host: host(Some(Disabled), None, None, Some(Disabled)),
            cmdline: PLAIN,
            base: Base::Configured(Disabled),
            sed: Some("permissive"),
            paragraph: Paragraph::Relabel(EditSed),
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** disabled"],
            audit_absent: &[NOT_READ],
        },
        Row {
            label: "no baseline, config permissive",
            host: host(Some(Permissive), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Unread,
            sed: Some("permissive"),
            paragraph: Paragraph::Permissive(DeleteSed),
            comments: &[],
            kargs: &["nosmt=force"],
            audit: &["- **Mode:** permissive"],
            audit_absent: &[NOT_READ],
        },
    ]
}

/// Every row of the mode table: the mode lines, the kargs.d file and the
/// audit rows; every row without a paragraph or a `sed` renders neither.
#[test]
fn mode_table() {
    let mut failures = Vec::new();
    for row in mode_rows() {
        let snap = snapshot(
            SelinuxModes::Host(row.host.clone()),
            row.cmdline,
            base_selinux(row.base),
        );
        let export = Export::of(&snap);
        let security = export.security();
        let label = row.label;
        let show = security.join("\n");

        if let Some(line) = security
            .iter()
            .find(|l| l.starts_with('#') && l.contains("journalctl"))
        {
            failures.push(format!(
                "{label}: journalctl finds no AVC while auditd runs: {line:?}"
            ));
        }

        let seds: Vec<&String> = security.iter().filter(|l| l.contains("sed -i")).collect();
        match row.sed {
            Some(word) => {
                if seds != [&sed_run(word)] {
                    failures.push(format!("{label}: want {:?}, got {seds:?}", sed_run(word)));
                }
            }
            None if !seds.is_empty() => failures.push(format!("{label}: unexpected {seds:?}")),
            None => {}
        }
        let found: Vec<Paragraph> = [DeleteSed, EditSed]
            .into_iter()
            .flat_map(|recovery| {
                [
                    (
                        Paragraph::Permissive(recovery),
                        with_recovery(PERMISSIVE_PARAGRAPH, recovery),
                    ),
                    (
                        Paragraph::Relabel(recovery),
                        with_recovery(&relabel_paragraph(), recovery),
                    ),
                ]
            })
            .filter(|(_, block)| holds_block(&security, block))
            .map(|(paragraph, _)| paragraph)
            .collect();
        let paragraph = match found.as_slice() {
            [] => Paragraph::None,
            [one] => *one,
            more => {
                failures.push(format!("{label}: paragraphs {more:?}:\n{show}"));
                Paragraph::None
            }
        };
        if matches!(
            row.paragraph,
            Paragraph::Permissive(EditSed) | Paragraph::Relabel(EditSed)
        ) && security.iter().any(|l| l.contains("delete the sed line"))
        {
            failures.push(format!(
                "{label}: deleting the sed line gives the image the base's mode:\n{show}"
            ));
        }
        if paragraph != row.paragraph {
            failures.push(format!(
                "{label}: want {:?}, got {paragraph:?}:\n{show}",
                row.paragraph
            ));
        }
        for line in row.comments {
            if !security.iter().any(|l| l == line) {
                failures.push(format!("{label}: no line {line:?}:\n{show}"));
            }
        }
        if row.paragraph == Paragraph::None
            && row.comments.is_empty()
            && row.sed.is_none()
            && let Some(line) = security.iter().find(|l| l.contains("SELinux mode"))
        {
            failures.push(format!("{label}: unexpected mode line {line:?}"));
        }
        for sentence in [ENFORCING_0_SENTENCE, SELINUX_0_SENTENCE] {
            if security.iter().any(|l| l == sentence) && !row.comments.contains(&sentence) {
                failures.push(format!("{label}: unexpected {sentence:?}"));
            }
        }

        let kargs = export.kargs();
        if kargs != row.kargs {
            failures.push(format!("{label}: kargs {kargs:?}, want {:?}", row.kargs));
        }

        let audit = export.audit();
        for text in row.audit {
            if !audit.contains(text) {
                failures.push(format!("{label}: audit lacks {text:?}:\n{audit}"));
            }
        }
        for text in row.audit_absent {
            if audit.contains(text) {
                failures.push(format!("{label}: audit holds {text:?}:\n{audit}"));
            }
        }
        if audit.contains("journalctl") {
            failures.push(format!("{label}: audit names journalctl:\n{audit}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// What the mode `sed` edits; a line holding it is the `sed` line the
/// permissive paragraph says to delete.
const SED_PATTERN: &str = "s/^SELINUX=";

/// Every mode-table row that writes a `sed`, with a boolean the policy
/// `RUN` sets: deleting the `sed` line, as the permissive paragraph says,
/// leaves a Containerfile whose instructions all parse, with the policy
/// `RUN` intact.
#[test]
fn deleting_the_sed_line_leaves_a_valid_containerfile() {
    let mut failures = Vec::new();
    for row in mode_rows().into_iter().filter(|row| row.sed.is_some()) {
        let mut snap = snapshot(
            SelinuxModes::Host(row.host.clone()),
            row.cmdline,
            base_selinux(row.base),
        );
        snap.selinux
            .as_mut()
            .expect("a SELinux section")
            .boolean_overrides = vec![SelinuxBoolean {
            name: "httpd_can_network_connect".into(),
            value: true,
        }];
        let label = row.label;
        let containerfile = Export::of(&snap).containerfile();
        let deleted: Vec<&str> = containerfile
            .lines()
            .filter(|l| !l.contains(SED_PATTERN))
            .collect();
        if deleted.len() + 1 != containerfile.lines().count() {
            failures.push(format!("{label}: want one sed line:\n{containerfile}"));
            continue;
        }
        for pair in deleted.windows(2) {
            if pair[1].trim_start().starts_with("&&") && !pair[0].ends_with('\\') {
                failures.push(format!(
                    "{label}: {:?} continues no instruction:\n{}",
                    pair[1],
                    deleted.join("\n")
                ));
            }
        }
        if deleted.last().is_some_and(|l| l.ends_with('\\')) {
            failures.push(format!("{label}: the Containerfile ends in a continuation"));
        }
        let edited = deleted.join("\n") + "\n";
        let parsed = std::panic::catch_unwind(|| {
            sel::run_instructions(&sel::selinux_block(&edited))
                .into_iter()
                .map(|run| run.command)
                .collect::<Vec<_>>()
        });
        match parsed {
            Ok(runs) => {
                if runs != ["setsebool -P httpd_can_network_connect=on"] {
                    failures.push(format!("{label}: SELinux RUNs left {runs:?}"));
                }
            }
            Err(_) => failures.push(format!(
                "{label}: the SELinux section does not parse:\n{edited}"
            )),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// A nothing-read host on a disabled base boots permissive, and the
/// comment does not claim a host booted any mode.
#[test]
fn selinux_mode_disabled_base_unread_host() {
    let snap = snapshot(
        SelinuxModes::Host(HostSelinuxMode::default()),
        PLAIN,
        base_selinux(Base::Configured(Disabled)),
    );
    let export = Export::of(&snap);
    let security = export.security();
    assert!(security.contains(&sed_run("permissive")), "{security:?}");
    assert!(
        security.iter().all(|l| !l.contains("source host booted")),
        "{security:?}"
    );
    assert!(
        security
            .iter()
            .any(|l| l.contains("Never set it to") || l.contains("never set it to")),
        "{security:?}"
    );
}

/// A base whose kargs.d sets `enforcing=1` gets a comment naming it and
/// an audit row, for an enforcing host too. The image keeps that argument
/// (decision 14), and it decides the mode over the config the `sed` sets,
/// so neither the comments nor the audit claim the image boots the
/// config's mode or follows a host's boot mode: each says the config is
/// set and the base's kernel arguments can override it.
#[test]
fn selinux_mode_base_kernel_arguments() {
    for (host_mode, base_mode) in [
        (
            host(Some(Enforcing), None, None, Some(Enforcing)),
            Enforcing,
        ),
        (
            host(Some(Permissive), None, None, Some(Permissive)),
            Enforcing,
        ),
        // Running enforcing, booting permissive: the running-mode row.
        (
            host(Some(Permissive), None, None, Some(Enforcing)),
            Enforcing,
        ),
        (host(Some(Disabled), None, None, Some(Disabled)), Enforcing),
        // Nothing read on a base configured disabled.
        (HostSelinuxMode::default(), Disabled),
    ] {
        let mut base = base_selinux(Base::Configured(base_mode)).expect("a base");
        base.kernel_args = vec!["enforcing=1".into()];
        let snap = snapshot(SelinuxModes::Host(host_mode.clone()), PLAIN, Some(base));
        let export = Export::of(&snap);
        let security = export.security();
        assert!(
            security
                .iter()
                .any(|l| l.starts_with("# This base's kargs.d sets enforcing=1.")),
            "{host_mode:?}: {security:?}"
        );
        let audit = export.audit();
        assert!(
            audit.contains("- **Base kernel arguments:** `enforcing=1`"),
            "{host_mode:?}: {audit}"
        );

        // No boot claim the inherited argument contradicts.
        let comments = security.join("\n");
        for claim in [
            "so this image does too",
            "This image\n# boots permissive",
            "this image boots permissive",
        ] {
            assert!(
                !comments.contains(claim),
                "{host_mode:?}: comments claim {claim:?}:\n{comments}"
            );
        }
        for claim in ["the image boots", "the image follows the boot mode"] {
            assert!(
                !audit.contains(claim),
                "{host_mode:?}: audit claims {claim:?}:\n{audit}"
            );
        }
        // What the image's config sets, qualified.
        let word = if host_mode.booted() == Some(Enforcing) {
            "enforcing"
        } else {
            "permissive"
        };
        assert!(
            audit.contains(&format!(
                "the image's config sets {word}, and this base's kernel arguments can override it"
            )),
            "{host_mode:?}: {audit}"
        );
        if word == "permissive" {
            assert!(
                comments.contains("This base's kernel arguments, below, can")
                    || comments.contains("This base's\n# kernel arguments, below, can"),
                "{host_mode:?}: {comments}"
            );
        }
    }
}

/// A snapshot with no SELinux section on a base configured disabled: the
/// image boots permissive and the `sed` says so, and the audit reports that
/// correction although no host record exists to hang it on (decision 23,
/// § 7.4).
#[test]
fn selinux_mode_disabled_base_no_selinux_section() {
    let mut snap = snapshot(
        SelinuxModes::Host(HostSelinuxMode::default()),
        PLAIN,
        base_selinux(Base::Configured(Disabled)),
    );
    snap.selinux = None;
    let export = Export::of(&snap);
    let security = export.security();
    assert!(security.contains(&sed_run("permissive")), "{security:?}");
    let audit = export.audit();
    assert!(
        audit.contains(
            "- **Mode not read:** this base is configured disabled, so the image boots permissive"
        ),
        "{audit}"
    );

    // Control: an enforcing base writes nothing and reports nothing.
    let mut snap = snapshot(
        SelinuxModes::Host(HostSelinuxMode::default()),
        PLAIN,
        base_selinux(Base::Configured(Enforcing)),
    );
    snap.selinux = None;
    let audit = Export::of(&snap).audit();
    assert!(!audit.contains(NOT_READ), "{audit}");
}

/// A host whose `SELINUXTYPE` is not the base's gets one FIXME naming both.
#[test]
fn selinux_mode_other_policy_type() {
    let mut mls = host(Some(Enforcing), None, None, Some(Enforcing));
    mls.policy_type = Some("mls".into());
    let snap = snapshot(
        SelinuxModes::Host(mls),
        PLAIN,
        base_selinux(Base::Configured(Enforcing)),
    );
    let export = Export::of(&snap);
    let fixmes: Vec<String> = export
        .security()
        .into_iter()
        .filter(|l| l.starts_with("# FIXME") && l.contains("policy type"))
        .collect();
    assert_eq!(fixmes.len(), 1, "{fixmes:?}");
    assert!(
        fixmes[0].contains("mls") && fixmes[0].contains("targeted"),
        "{fixmes:?}"
    );
    assert!(export.audit().contains("- **Policy type:**"));

    // The same type as the base: no FIXME.
    let snap = snapshot(
        SelinuxModes::Host(host(Some(Enforcing), None, None, Some(Enforcing))),
        PLAIN,
        base_selinux(Base::Configured(Enforcing)),
    );
    let export = Export::of(&snap);
    assert!(
        export.security().iter().all(|l| !l.contains("policy type")),
        "{:?}",
        export.security()
    );
}

/// A fleet with hosts enforcing, permissive and disabled boots permissive,
/// with the relabel paragraph and one line per non-enforcing mode naming
/// its hosts; a host name with a newline stays one comment line.
#[test]
fn selinux_mode_fleet_any_non_enforcing() {
    let hosts: BTreeMap<String, HostSelinuxMode> = [
        ("web1", host(Some(Enforcing), None, None, Some(Enforcing))),
        ("web2", host(Some(Permissive), None, None, Some(Permissive))),
        (
            "db\nRUN id",
            host(Some(Disabled), None, None, Some(Disabled)),
        ),
        ("cache", HostSelinuxMode::default()),
    ]
    .into_iter()
    .map(|(name, h)| (name.to_string(), h))
    .collect();
    let snap = snapshot(
        SelinuxModes::Fleet { hosts },
        PLAIN,
        base_selinux(Base::Configured(Enforcing)),
    );
    let export = Export::of(&snap);
    let security = export.security();
    let show = security.join("\n");
    assert!(security.contains(&sed_run("permissive")), "{show}");
    let fleet_relabel: Vec<&str> =
        std::iter::once("# SELinux mode: a source host booted with SELinux disabled. This image")
            .chain(relabel_paragraph().into_iter().skip(1))
            .collect();
    assert!(holds_block(&security, &fleet_relabel), "{show}");
    assert!(
        security
            .iter()
            .any(|l| l == "# Hosts that booted permissive: web2."),
        "{show}"
    );
    assert!(
        security
            .iter()
            .any(|l| l == "# Hosts that booted disabled: db\\nRUN id."),
        "{show}"
    );
    assert!(
        export.containerfile().lines().all(|l| l != "RUN id"),
        "a host name ended its comment"
    );
    let audit = export.audit();
    for text in [
        "- **Hosts that booted enforcing:** `web1`",
        "- **Hosts that booted permissive:** `web2`",
        "- **Hosts that booted disabled:**",
        "- **Mode not read:** `cache`",
    ] {
        assert!(audit.contains(text), "{text}:\n{audit}");
    }
}

/// A fleet section that only lists hosts nothing was read from is no
/// readable host: the image keeps the base's mode.
#[test]
fn selinux_mode_fleet_all_unread() {
    let hosts: BTreeMap<String, HostSelinuxMode> = ["a", "b"]
        .into_iter()
        .map(|n| (n.to_string(), HostSelinuxMode::default()))
        .collect();
    let snap = snapshot(
        SelinuxModes::Fleet { hosts },
        PLAIN,
        base_selinux(Base::Configured(Enforcing)),
    );
    let export = Export::of(&snap);
    assert!(
        export
            .security()
            .iter()
            .all(|l| !l.contains("SELinux mode")),
        "{:?}",
        export.security()
    );
    assert!(export.audit().contains("- **Mode not read:** `a`, `b`"));
}

/// The kargs.d writer leaves out every SELinux argument: nothing carried,
/// owed or unwritable, and `autorelabel` gets an audit row.
#[test]
fn selinux_mode_kargs_leave_out_selinux_arguments() {
    let cmdline = "quiet foo=1 selinux=0 enforcing=0 autorelabel=1";
    let snap = snapshot(
        SelinuxModes::Host(host(Some(Enforcing), Some(false), Some(false), None)),
        cmdline,
        base_selinux(Base::Configured(Enforcing)),
    );
    let export = Export::of(&snap);
    assert_eq!(export.kargs(), vec!["foo=1"]);
    assert!(owed_kernel_arguments(&snap).is_empty());
    assert_eq!(unwritable_kernel_arguments(&snap), 0);
    assert!(
        export.audit().contains("`autorelabel`"),
        "{}",
        export.audit()
    );
}
