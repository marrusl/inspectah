//! The image's SELinux mode (SELinux mode and policy spec § 7.1, § 7.3,
//! decisions 13 to 17, 23 and 24; § 9.1 "Mode table" and "Never
//! disabled").
//!
//! Each row is rendered as `inspectah scan` writes it (`render_all`) and
//! checked on the output contract: the Containerfile's SELinux section,
//! the kargs.d file and the audit report. The comment text is the spec's,
//! written out here rather than read from the renderer.

use std::collections::BTreeMap;
use std::path::Path;

use inspectah_core::baseline::{BaseSelinux, BaselineData};
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::selinux::{HostSelinuxMode, SelinuxMode, SelinuxModes, SelinuxSection};
use inspectah_pipeline::render::configtree::{owed_kernel_arguments, unwritable_kernel_arguments};
use inspectah_pipeline::render::render_all;
use proptest::prelude::*;
use tempfile::TempDir;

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
    "# list its denials with `ausearch -m AVC -ts boot` (audit package) or",
    "# `journalctl -b -g 'avc: +denied'`. Fix each with a boolean, a file",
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
    "# Files written while SELinux was off have no labels. Relabel data you bring",
    "# from that host, under /var or restored from backup, while this image runs",
    "# permissive: restorecon -RF /var, or only the restored paths. Touching",
    "# /.autorelabel does not work here; the root filesystem is read-only. The",
    "# longer the host ran disabled, the more there is to relabel, and returning",
    "# to enforcing may not be practical.",
];

/// § 7.3's kernel-argument sentence for a host booted with `enforcing=0`.
const ENFORCING_0_SENTENCE: &str =
    "# The host set enforcing=0 on its kernel command line; this image does not carry it.";

/// The same sentence for `selinux=0` (decision 16).
const SELINUX_0_SENTENCE: &str =
    "# The host set selinux=0 on its kernel command line; this image does not carry it.";

/// The `RUN` the mode line is in until the policy `RUN` takes it in.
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

/// Which teaching paragraph a row expects.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Paragraph {
    None,
    Permissive,
    Relabel,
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
            paragraph: Paragraph::Permissive,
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
            paragraph: Paragraph::Permissive,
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
            paragraph: Paragraph::Relabel,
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
            paragraph: Paragraph::Relabel,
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
            audit: &["- **Mode:** enforcing", RUNNING],
            audit_absent: &[NOT_READ],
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
            audit: &["- **Base mode not set:**"],
            audit_absent: &[NOT_READ],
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
            label: "no baseline, config permissive",
            host: host(Some(Permissive), None, None, Some(Permissive)),
            cmdline: PLAIN,
            base: Base::Unread,
            sed: Some("permissive"),
            paragraph: Paragraph::Permissive,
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
        let has_permissive = holds_block(&security, PERMISSIVE_PARAGRAPH);
        let has_relabel = holds_block(&security, &relabel_paragraph());
        let paragraph = match (has_permissive, has_relabel) {
            (true, false) => Paragraph::Permissive,
            (false, true) => Paragraph::Relabel,
            (false, false) => Paragraph::None,
            (true, true) => {
                failures.push(format!("{label}: both paragraphs:\n{show}"));
                Paragraph::None
            }
        };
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
/// an audit row, for an enforcing host too.
#[test]
fn selinux_mode_base_kernel_arguments() {
    for host_mode in [
        host(Some(Enforcing), None, None, Some(Enforcing)),
        host(Some(Permissive), None, None, Some(Permissive)),
    ] {
        let mut base = base_selinux(Base::Configured(Enforcing)).expect("a base");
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
    }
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

// ---------------------------------------------------------------------------
// Never disabled
// ---------------------------------------------------------------------------

/// The text no exported file may hold (decision 15).
const DISABLED_LINE: &str = "SELINUX=disabled";

/// Names no kargs.d file may set (decision 16).
const KARGS_SELINUX_NAMES: [&str; 3] = ["selinux=", "enforcing=", "autorelabel"];

/// Every file under `root`.
// Walks the export this test just rendered.
#[allow(clippy::disallowed_methods)]
fn walk(root: &Path) -> Vec<std::path::PathBuf> {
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

/// The never-disabled violations in one export, one line each.
// Reads the export this test just rendered.
#[allow(clippy::disallowed_methods)]
fn never_disabled_violations(label: &str, export: &Export) -> Vec<String> {
    let mut out = Vec::new();
    for path in walk(export.dir.path()) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(export.dir.path())
            .expect("under the export");
        if text.contains(DISABLED_LINE) {
            out.push(format!("{label}: {} holds {DISABLED_LINE}", rel.display()));
        }
        if rel.starts_with("config/usr/lib/bootc/kargs.d") {
            for name in KARGS_SELINUX_NAMES {
                if text.contains(name) {
                    out.push(format!("{label}: {} holds {name}", rel.display()));
                }
            }
        }
    }
    out
}

/// Every snapshot fixture at the current schema, by path.
// Reads the repository's recorded fixtures, not host files.
#[allow(clippy::disallowed_methods)]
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
            let snap = InspectionSnapshot::load(&json)
                .unwrap_or_else(|e| panic!("{name} does not load: {e}"));
            found.push((name, snap));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Every fixture, as recorded and with its host booted disabled by
/// `selinux=0` on a base configured disabled: no file says
/// `SELINUX=disabled`, and no kargs.d file sets an SELinux argument.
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
        for (variant, snap) in [("as recorded", &snap), ("booted disabled", &worst)] {
            failures.extend(never_disabled_violations(
                &format!("{name} ({variant})"),
                &Export::of(snap),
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

    /// Generated hosts and fleets, over every base: no file says
    /// `SELINUX=disabled`, and no kargs.d file sets an SELinux argument.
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
        let snap = snapshot(modes, &cmdline.join(" "), base_selinux(base));
        let violations = never_disabled_violations("generated", &Export::of(&snap));
        prop_assert!(violations.is_empty(), "{}", violations.join("\n"));
    }
}
