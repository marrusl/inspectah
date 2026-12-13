//! Snapshot values in comment lines stay inside their comment.
//!
//! A rendered comment line that carries a snapshot value ends early when
//! the value holds a line terminator, and whatever follows becomes an
//! instruction, or at least a line a reviewer is shown that the file does
//! not hold. Each row below poisons one field that reaches a comment, for
//! every terminator in `LINE_TERMINATORS` and for CRLF, renders the whole
//! file, and checks the result split on every terminator: the payload is
//! present, it never opens a line, and every line holding it is a comment.
//! Each row is also driven with every invisible format character the
//! escaper lists (bidi controls, zero-width characters), which must reach
//! the comment in escaped form, never raw, and with text that needs the
//! zero-width joiner or non-joiner, which must reach it as it is.
//! One field per row, because a fixture that poisons two fields only
//! reaches the first one the renderer refuses.

use inspectah_core::types::verified_upload::VerifiedUploads;
use std::collections::HashMap;

use inspectah_core::accounts::account_ref;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::containers::{ContainerSection, FlatpakApp};
use inspectah_core::types::group_render::{DegradationReason, GroupRenderState, RenderContext};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::network::{NMConnection, NetworkSection, ProxyEntry, StaticRouteFile};
use inspectah_core::types::nonrpm::{
    FileType, NonRpmItem, NonRpmSoftwareSection, UnmanagedFile, UnmanagedFileSection,
};
use inspectah_core::types::ownership::{Mode, Ownership};
use inspectah_core::types::redaction::{DetectionMethod, RedactionFinding, RedactionKind};
use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};
use inspectah_core::types::storage::{FstabEntry, StorageSection, VarDirBacking, VarDirectory};
use inspectah_core::util::{METHOD_GEM_LOCKFILE, METHOD_NPM_LOCKFILE, METHOD_PYTHON_VENV};
use inspectah_pipeline::render::comment::LINE_TERMINATORS;
use inspectah_pipeline::render::configtree::write_config_tree;
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_pipeline::render::kickstart::render_kickstart;
use inspectah_pipeline::render::write_tmpfiles_conf;

/// Recorded ownership, with `owner` as both owner and group.
fn stat_ownership(mode: u16, uid: u32, owner: &str) -> Ownership {
    Ownership::Recorded {
        owner: account_ref(uid, Some(owner.into())),
        group: account_ref(uid, Some(owner.into())),
        mode: Mode::new(mode).expect("valid mode"),
    }
}

/// What the hostile value tries to start a line with.
const PAYLOAD: &str = "RUN echo pwned";

/// Every separator a row is driven with: each terminator alone, and CRLF.
fn separators() -> Vec<String> {
    LINE_TERMINATORS
        .iter()
        .map(char::to_string)
        .chain(std::iter::once("\r\n".to_string()))
        .collect()
}

/// A value whose terminator would open a line with the payload.
fn hostile(sep: &str) -> String {
    format!("x{sep}{PAYLOAD}")
}

/// One poisoned field: the comment that names it, and how to render the
/// whole file with `value` in that field.
struct Row {
    field: &'static str,
    /// The start of the comment line the value must land in, which proves
    /// the row reached its site rather than passing vacuously.
    comment: &'static str,
    render: fn(&str) -> String,
}

/// Why `output` fails the row, or `None` when the value stayed inside its
/// comment.
fn escape_failure(comment: &str, output: &str) -> Option<String> {
    let lines: Vec<&str> = output.split(LINE_TERMINATORS).collect();
    if !lines
        .iter()
        .any(|l| l.trim_start().starts_with(comment) && l.contains(PAYLOAD))
    {
        return Some(format!("no `{comment}` line carries the value"));
    }
    for line in lines.iter().map(|l| l.trim_start()) {
        if line.starts_with(PAYLOAD) {
            return Some(format!("the value opened a line: {line:?}"));
        }
        if line.contains(PAYLOAD) && !line.starts_with('#') {
            return Some(format!(
                "the value reached a line that is not a comment: {line:?}"
            ));
        }
    }
    None
}

/// Every invisible format character the comment escaper lists. None
/// ends a line; each reorders or hides text when a person reads the file.
const FORMAT_CHARS: &[char] = &[
    '\u{ad}', '\u{61c}', '\u{200b}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}',
    '\u{202d}', '\u{202e}', '\u{2060}', '\u{2061}', '\u{2062}', '\u{2063}', '\u{2064}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}', '\u{feff}',
];

/// The zero-width non-joiner and joiner, which the escaper leaves as they
/// are: they choose letter forms in Persian and Indic scripts and join
/// emoji sequences, and cannot reorder text.
const JOINERS: &[char] = &['\u{200c}', '\u{200d}'];

/// Text that needs a joiner: each joiner alone, a Persian word with a
/// non-joiner ("mi-khaham", I want), a Devanagari half form whose joiner
/// follows the virama, a combining mark, and an emoji ZWJ sequence
/// (woman technologist).
const JOINER_TEXTS: &[&str] = &[
    "\u{200c}",
    "\u{200d}",
    "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
    "\u{915}\u{94d}\u{200d}\u{937}",
    "\u{1f469}\u{200d}\u{1f4bb}",
];

/// Why `output` fails for a value carrying the format character `c`, or
/// `None` when a comment shows it escaped and no comment line holds it
/// raw. Any comment counts, not only the row's: a row whose comment is a
/// refusal of a value with a terminator gets no refusal for a format
/// character, which ends no line, and the value reaches the section's
/// other comments instead.
fn format_failure(output: &str, c: char) -> Option<String> {
    let escaped = format!("x{}{PAYLOAD}", c.escape_unicode());
    let lines: Vec<&str> = output.split('\n').map(str::trim_start).collect();
    if !lines
        .iter()
        .any(|l| l.starts_with('#') && l.contains(&escaped))
    {
        return Some("no comment line carries the escaped value".to_string());
    }
    lines
        .iter()
        .find(|l| l.starts_with('#') && l.contains(c))
        .map(|l| format!("a comment holds the raw character: {l:?}"))
}

/// Rows whose site writes the refused value in Rust's `{:?}` form, which
/// escapes the joiners itself; the comment escaper leaves that text alone.
const DEBUG_QUOTED_ROWS: &[&str] = &["tuned profile"];

/// Why `output` fails for row `field` and a value carrying `text`, which
/// holds a joiner, or `None` when a comment shows the value as the site
/// wrote it: as it is, or in `{:?}` form for a [`DEBUG_QUOTED_ROWS`] row.
/// Outside those rows no line may show a joiner escaped.
fn joiner_failure(field: &str, output: &str, text: &str) -> Option<String> {
    let value = format!("x{text}{PAYLOAD}");
    let debug_quoted = DEBUG_QUOTED_ROWS.contains(&field);
    let shown = if debug_quoted {
        format!("{value:?}")
    } else {
        value
    };
    let lines: Vec<&str> = output.split('\n').map(str::trim_start).collect();
    if !lines
        .iter()
        .any(|l| l.starts_with('#') && l.contains(&shown))
    {
        return Some(format!("no comment line carries {shown:?}"));
    }
    if debug_quoted {
        return None;
    }
    let escaped: Vec<String> = JOINERS
        .iter()
        .map(|c| c.escape_unicode().to_string())
        .collect();
    lines
        .iter()
        .find(|l| escaped.iter().any(|e| l.contains(e.as_str())))
        .map(|l| format!("a line holds an escaped joiner: {l:?}"))
}

/// Run every row for every separator, every format character and every
/// joiner text, and report all the failures at once.
fn check_rows(rows: &[Row]) {
    let mut failures = Vec::new();
    for row in rows {
        for sep in separators() {
            let output = (row.render)(&hostile(&sep));
            if let Some(why) = escape_failure(row.comment, &output) {
                failures.push(format!("{} ({sep:?}): {why}\n{output}", row.field));
            }
        }
        for &c in FORMAT_CHARS {
            let output = (row.render)(&hostile(&c.to_string()));
            if let Some(why) = format_failure(&output, c) {
                failures.push(format!("{} ({c:?}): {why}\n{output}", row.field));
            }
        }
        for text in JOINER_TEXTS {
            let output = (row.render)(&hostile(text));
            if let Some(why) = joiner_failure(row.field, &output, text) {
                failures.push(format!("{} ({text:?}): {why}\n{output}", row.field));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// ---------------------------------------------------------------------------
// Snapshot builders
// ---------------------------------------------------------------------------

fn package(name: &str, arch: &str, state: PackageState, source_repo: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        version: "1.0".into(),
        release: "1.el9".into(),
        arch: arch.into(),
        state,
        disposition: Disposition::included(),
        source_repo: source_repo.into(),
        ..Default::default()
    }
}

fn with_packages(packages: Vec<PackageEntry>) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: packages,
        ..Default::default()
    });
    snap
}

fn with_group(name: &str) -> InspectionSnapshot {
    let mut snap = with_packages(vec![package(
        "vim",
        "x86_64",
        PackageState::Added,
        "appstream",
    )]);
    if let Some(rpm) = snap.rpm.as_mut() {
        rpm.installed_groups = Some(vec![InstalledGroup {
            name: name.into(),
            members: vec!["vim".into()],
            optional_installed: vec!["vim".into()],
            membership: inspectah_core::types::rpm::GroupMembership::Verified { missing: vec![] },
        }]);
    }
    snap
}

fn degraded_context(group: &str) -> RenderContext {
    RenderContext {
        group_states: HashMap::from([(
            group.to_string(),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberExcluded,
            },
        )]),
        ..Default::default()
    }
}

fn with_unmanaged(file: UnmanagedFile) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![UnmanagedFile {
            disposition: Disposition::included(),
            ..file
        }],
        ..Default::default()
    });
    snap
}

fn with_non_rpm(item: NonRpmItem) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            disposition: Disposition::included(),
            ..item
        }],
        ..Default::default()
    });
    snap
}

fn language_item(method: &str, path: &str, confidence: &str, manifests: &[&str]) -> NonRpmItem {
    NonRpmItem {
        path: path.into(),
        name: "app".into(),
        method: method.into(),
        confidence: confidence.into(),
        manifest_files: manifests
            .iter()
            .map(|m| (m.to_string(), "{}".to_string()))
            .collect(),
        ..Default::default()
    }
}

fn migration_item(path: &str, method: &str, notes: &str, shared_libs: &[&str]) -> NonRpmItem {
    NonRpmItem {
        path: path.into(),
        name: "tool".into(),
        method: method.into(),
        review_status: "migration_planned".into(),
        notes: notes.into(),
        shared_libs: shared_libs.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn with_network(network: NetworkSection) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.network = Some(network);
    snap
}

fn redaction(path: &str, remediation: &str, kind: RedactionKind) -> RedactionFinding {
    RedactionFinding {
        path: path.into(),
        source: "file".into(),
        kind,
        pattern: "password".into(),
        remediation: remediation.into(),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: None,
        finding_kind: None,
    }
}

fn with_redaction(finding: RedactionFinding) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.redactions = vec![finding];
    snap
}

fn containerfile(snap: &InspectionSnapshot) -> String {
    render_containerfile(snap, None, None)
}

// ---------------------------------------------------------------------------
// Containerfile
// ---------------------------------------------------------------------------

const CONTAINERFILE_ROWS: &[Row] = &[
    Row {
        field: "locally installed package name",
        comment: "# TODO:",
        render: |v| {
            containerfile(&with_packages(vec![package(
                v,
                "x86_64",
                PackageState::LocalInstall,
                "",
            )]))
        },
    },
    Row {
        field: "repo-less package arch",
        comment: "# TODO:",
        render: |v| {
            containerfile(&with_packages(vec![package(
                "tool",
                v,
                PackageState::NoRepo,
                "",
            )]))
        },
    },
    Row {
        field: "package name with no recorded source repo",
        comment: "# TODO:",
        render: |v| {
            containerfile(&with_packages(vec![package(
                v,
                "x86_64",
                PackageState::Added,
                "",
            )]))
        },
    },
    Row {
        field: "degraded group name",
        comment: "# \"x",
        render: |v| render_containerfile(&with_group(v), None, Some(&degraded_context(v))),
    },
    Row {
        field: "group name with optional members",
        comment: "# Optional members from",
        render: |v| render_containerfile(&with_group(v), None, Some(&RenderContext::default())),
    },
    Row {
        field: "unmanaged path under /srv",
        comment: "#   /srv/x",
        render: |v| {
            containerfile(&with_unmanaged(UnmanagedFile {
                path: format!("/srv/{v}"),
                ..Default::default()
            }))
        },
    },
    Row {
        field: "unmanaged symlink with no target",
        comment: "# SYMLINK:",
        render: |v| {
            containerfile(&with_unmanaged(UnmanagedFile {
                path: format!("/opt/{v}"),
                file_type: FileType::Symlink,
                ..Default::default()
            }))
        },
    },
    Row {
        field: "low-confidence pip path",
        comment: "# pip packages:",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_PYTHON_VENV,
                &format!("opt/{v}"),
                "low",
                &[],
            )))
        },
    },
    Row {
        field: "low-confidence npm path",
        comment: "# npm packages:",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_NPM_LOCKFILE,
                &format!("opt/{v}"),
                "low",
                &[],
            )))
        },
    },
    Row {
        field: "low-confidence gem path",
        comment: "# gem packages:",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_GEM_LOCKFILE,
                &format!("opt/{v}"),
                "low",
                &[],
            )))
        },
    },
    Row {
        field: "high-confidence venv path",
        comment: "# WARNING: path contains unsafe characters",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_PYTHON_VENV,
                &format!("opt/{v}"),
                "high",
                &["requirements.txt"],
            )))
        },
    },
    Row {
        field: "medium-confidence venv path",
        comment: "# WARNING: path contains unsafe characters",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_PYTHON_VENV,
                &format!("opt/{v}"),
                "medium",
                &[],
            )))
        },
    },
    Row {
        field: "high-confidence npm project path",
        comment: "# WARNING: path contains unsafe characters",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_NPM_LOCKFILE,
                &format!("opt/{v}"),
                "high",
                &["package.json", "package-lock.json"],
            )))
        },
    },
    Row {
        field: "medium-confidence npm project path",
        comment: "# WARNING: path contains unsafe characters",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_NPM_LOCKFILE,
                &format!("opt/{v}"),
                "medium",
                &[],
            )))
        },
    },
    Row {
        field: "high-confidence gem project path",
        comment: "# WARNING: path contains unsafe characters",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_GEM_LOCKFILE,
                &format!("opt/{v}"),
                "high",
                &["Gemfile", "Gemfile.lock"],
            )))
        },
    },
    Row {
        field: "medium-confidence gem project path",
        comment: "# WARNING: path contains unsafe characters",
        render: |v| {
            containerfile(&with_non_rpm(language_item(
                METHOD_GEM_LOCKFILE,
                &format!("opt/{v}"),
                "medium",
                &[],
            )))
        },
    },
    Row {
        field: "migration-planned binary path",
        comment: "# /opt/x",
        render: |v| {
            containerfile(&with_non_rpm(migration_item(
                &format!("/opt/{v}"),
                "elf",
                "",
                &[],
            )))
        },
    },
    Row {
        field: "migration-planned binary method",
        comment: "# /opt/tool",
        render: |v| containerfile(&with_non_rpm(migration_item("/opt/tool", v, "", &[]))),
    },
    Row {
        field: "migration-planned binary notes",
        comment: "# /opt/tool",
        render: |v| containerfile(&with_non_rpm(migration_item("/opt/tool", "elf", v, &[]))),
    },
    Row {
        field: "migration-planned binary shared library",
        comment: "# /opt/tool",
        render: |v| containerfile(&with_non_rpm(migration_item("/opt/tool", "elf", "", &[v]))),
    },
    Row {
        field: "/etc/hosts addition",
        comment: "#   x",
        render: |v| {
            containerfile(&with_network(NetworkSection {
                hosts_additions: vec![v.into()],
                ..Default::default()
            }))
        },
    },
    Row {
        field: "proxy source",
        comment: "# x",
        render: |v| {
            containerfile(&with_network(NetworkSection {
                proxy: vec![ProxyEntry {
                    source: v.into(),
                    line: "http_proxy=http://proxy:3128".into(),
                }],
                ..Default::default()
            }))
        },
    },
    Row {
        field: "proxy line",
        comment: "# /etc/environment:",
        render: |v| {
            containerfile(&with_network(NetworkSection {
                proxy: vec![ProxyEntry {
                    source: "/etc/environment".into(),
                    line: v.into(),
                }],
                ..Default::default()
            }))
        },
    },
    Row {
        field: "excluded secret path",
        comment: "#   x",
        render: |v| {
            containerfile(&with_redaction(redaction(
                v,
                "move it to a secret store",
                RedactionKind::Excluded,
            )))
        },
    },
    Row {
        field: "excluded secret remediation",
        comment: "#   /etc/app.conf",
        render: |v| {
            containerfile(&with_redaction(redaction(
                "/etc/app.conf",
                v,
                RedactionKind::Excluded,
            )))
        },
    },
    Row {
        field: "flagged secret path",
        comment: "#   x",
        render: |v| containerfile(&with_redaction(redaction(v, "", RedactionKind::Flagged))),
    },
    Row {
        field: "tuned profile",
        comment: "# FIXME: tuned profile name",
        render: |v| {
            let mut snap = InspectionSnapshot::new();
            snap.kernel_boot = Some(KernelBootSection {
                tuned_active: v.into(),
                tuned_disposition: Disposition::included(),
                ..Default::default()
            });
            containerfile(&snap)
        },
    },
];

#[test]
fn containerfile_comments_keep_every_hostile_value_inside_the_comment() {
    check_rows(CONTAINERFILE_ROWS);
}

// ---------------------------------------------------------------------------
// Kickstart suggestion
// ---------------------------------------------------------------------------

fn with_fstab(device: &str, mount_point: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: device.into(),
            mount_point: mount_point.into(),
            fstype: "nfs".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

const KICKSTART_ROWS: &[Row] = &[
    Row {
        field: "static connection name",
        comment: "# network --bootproto=static",
        render: |v| {
            render_kickstart(&with_network(NetworkSection {
                connections: vec![NMConnection {
                    name: v.into(),
                    method: "manual".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }))
        },
    },
    Row {
        field: "source hostname",
        comment: "# FIXME: source hostname",
        render: |v| {
            let mut snap = with_network(NetworkSection::default());
            snap.meta.insert("hostname".into(), v.into());
            render_kickstart(&snap)
        },
    },
    Row {
        field: "static route file path",
        comment: "# FIXME: review x",
        render: |v| {
            render_kickstart(&with_network(NetworkSection {
                static_routes: vec![StaticRouteFile {
                    path: v.into(),
                    name: "route-eth0".into(),
                }],
                ..Default::default()
            }))
        },
    },
    Row {
        field: "ip rule",
        comment: "# ip rule:",
        render: |v| {
            render_kickstart(&with_network(NetworkSection {
                ip_rules: vec![v.into()],
                ..Default::default()
            }))
        },
    },
    Row {
        field: "NFS device",
        comment: "# NFS:",
        render: |v| render_kickstart(&with_fstab(v, "/mnt/data")),
    },
    Row {
        field: "NFS mount point",
        comment: "# NFS:",
        render: |v| render_kickstart(&with_fstab("server:/export", v)),
    },
];

#[test]
fn kickstart_comments_keep_every_hostile_value_inside_the_comment() {
    check_rows(KICKSTART_ROWS);
}

// ---------------------------------------------------------------------------
// /var tmpfiles.d fragment
// ---------------------------------------------------------------------------

/// The `/var` fragment as `write_tmpfiles_conf` stages it, for a snapshot
/// whose one directory has a mode and is not created by anything the
/// export carries, so it renders here rather than as a `RUN mkdir`.
fn var_fragment(path: &str, backing: VarDirBacking) -> String {
    let mut snap = InspectionSnapshot::new();
    snap.storage = Some(StorageSection {
        var_directories: vec![VarDirectory {
            path: path.into(),
            ownership: stat_ownership(0o750, 0, "root"),
            backing: Some(backing),
        }],
        ..Default::default()
    });
    let dir = tempfile::tempdir().expect("tempdir");
    write_tmpfiles_conf(&snap, dir.path(), &Default::default()).expect("tmpfiles fragment");
    std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
    )
    .expect("fragment written")
}

const VAR_FRAGMENT_ROWS: &[Row] = &[
    Row {
        field: "refused /var path",
        comment: "# FIXME: create /var/lib/x",
        render: |v| var_fragment(&format!("/var/lib/{v}"), VarDirBacking::Unbacked),
    },
    Row {
        field: "tmpfiles.d fragment the export does not carry",
        comment: "# /var/lib/app: created on the host by /etc/tmpfiles.d/x",
        render: |v| {
            var_fragment(
                "/var/lib/app",
                VarDirBacking::Tmpfiles {
                    conf: format!("/etc/tmpfiles.d/{v}"),
                    line: "d /var/lib/app 0750 root root -".into(),
                },
            )
        },
    },
];

#[test]
fn var_fragment_comments_keep_every_hostile_value_inside_the_comment() {
    check_rows(VAR_FRAGMENT_ROWS);
}

// ---------------------------------------------------------------------------
// Flatpak provisioning unit
// ---------------------------------------------------------------------------

/// The remote comment in the generated unit stays one line, shows a
/// format character escaped and a joiner as it is. Only that line is
/// checked: the same remote name also reaches the unit's `ExecStart`
/// directive, which is not a comment site.
#[test]
fn flatpak_unit_remote_comment_keeps_a_hostile_remote_inside_the_comment() {
    let format_chars = FORMAT_CHARS.iter().map(char::to_string);
    let joiner_texts = JOINER_TEXTS.iter().map(|t| t.to_string());
    for sep in separators()
        .into_iter()
        .chain(format_chars)
        .chain(joiner_texts)
    {
        let remote = hostile(&sep);
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.App".into(),
                branch: "stable".into(),
                remote: remote.clone(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = tempfile::tempdir().expect("tempdir");
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).expect("config tree");
        let unit = std::fs::read_to_string(dir.path().join("flatpak/flatpak-provision.service"))
            .expect("unit written");

        let comments: Vec<&str> = unit
            .split('\n')
            .filter(|l| l.starts_with("# Remote "))
            .collect();
        assert_eq!(comments.len(), 1, "{sep:?}:\n{unit}");
        assert!(
            !comments[0].contains(LINE_TERMINATORS) && comments[0].contains(PAYLOAD),
            "{sep:?}: the remote left its comment: {:?}",
            comments[0]
        );
        assert!(
            !comments[0].contains(FORMAT_CHARS),
            "{sep:?}: the comment holds a raw format character: {:?}",
            comments[0]
        );
        if JOINER_TEXTS.contains(&sep.as_str()) {
            assert!(
                comments[0].contains(&remote),
                "{sep:?}: the comment does not show the joiner text as it is: {:?}",
                comments[0]
            );
        }
    }
}
