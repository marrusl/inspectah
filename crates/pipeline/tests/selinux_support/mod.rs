//! Shared fixtures and parsing helpers for the SELinux section tests:
//! `smoke_render.rs`, which compares the rendered section against the
//! spec's text, `selinux_policy_run_test.rs` and
//! `selinux_install_line_test.rs`. The section's settings are the commands
//! of one policy `RUN`; [`block_commands`] splits them out in the order a
//! build runs them, so how that `RUN` is read lives here once.

#![allow(dead_code)]

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextSource, SelinuxContext, SelinuxPortLabel,
    SelinuxSection,
};
use inspectah_pipeline::render::containerfile;

/// The banner `section()` emits for the Security & Access Control section.
pub const SELINUX_HEADER: &str = "# === Security & Access Control ===";

/// Banner prefix of every Containerfile section, used to confirm the blank
/// line that ends the SELinux block really ended it.
const SECTION_BANNER_PREFIX: &str = "# === ";

// ---------------------------------------------------------------------------
// Snapshot fixtures
// ---------------------------------------------------------------------------

/// `system_u:object_r:<type_>:s0`, the context every rule here carries unless
/// it says otherwise. `system_u` and `s0` are the two values § 5.1 suppresses
/// the `-s` and `-r` flags for, so a rule built from this context renders
/// `-t` alone.
pub fn ctx(type_: &str) -> SelinuxContext {
    SelinuxContext {
        user: "system_u".into(),
        role: "object_r".into(),
        type_: type_.into(),
        level: Some("s0".into()),
    }
}

pub fn label(spec: &str, file_type: FcontextFileType, type_: &str) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.into(),
        file_type,
        context: ctx(type_),
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

/// A `Label` carrying a context the `ctx` helper does not produce, for the
/// cases that exercise `-s` and `-r`.
pub fn label_with(
    spec: &str,
    file_type: FcontextFileType,
    context: SelinuxContext,
) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.into(),
        file_type,
        context,
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

/// A line the collector could not place. Display-only: it carries no
/// disposition and is not a decision, so § 4's count line excludes it.
pub fn unparsed(raw: &str) -> FcontextRule {
    FcontextRule::Unparsed {
        raw: raw.into(),
        hosts: None,
    }
}

pub fn unlabel(spec: &str, file_type: FcontextFileType) -> FcontextRule {
    FcontextRule::Unlabel {
        spec: spec.into(),
        file_type,
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

pub fn equivalence(subject: &str, labeled_like: &str) -> FcontextRule {
    FcontextRule::Equivalence {
        subject: subject.into(),
        labeled_like: labeled_like.into(),
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

pub fn port_label(label_type: &str, protocol: &str, port: &str) -> SelinuxPortLabel {
    SelinuxPortLabel {
        protocol: protocol.into(),
        port: port.into(),
        label_type: label_type.into(),
        disposition: Disposition::included(),
        aggregate: None,
    }
}

/// A snapshot whose only populated section is SELinux.
pub fn snapshot(
    rules: Vec<FcontextRule>,
    source: FcontextSource,
    ports: Vec<SelinuxPortLabel>,
) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.selinux = Some(SelinuxSection {
        mode: inspectah_core::types::selinux::SelinuxModes::Host(
            inspectah_core::types::selinux::HostSelinuxMode {
                configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                ..Default::default()
            },
        ),
        fcontext_rules: rules,
        fcontext_source: source,
        port_labels: ports,
        ..Default::default()
    });
    snap
}

/// The common case: policy-store order, no port labels.
pub fn snapshot_rules(rules: Vec<FcontextRule>) -> InspectionSnapshot {
    snapshot(rules, FcontextSource::PolicyStore, Vec::new())
}

// ---------------------------------------------------------------------------
// Block extraction
// ---------------------------------------------------------------------------

/// The body lines of the Security & Access Control section, banner excluded.
///
/// Panics when the section is absent, so a fixture that silently renders no
/// block fails its test instead of passing every absence assertion it makes.
pub fn selinux_block(output: &str) -> Vec<String> {
    let lines: Vec<&str> = output.lines().collect();
    let start = lines
        .iter()
        .position(|l| *l == SELINUX_HEADER)
        .unwrap_or_else(|| panic!("no SELinux section in the rendered Containerfile:\n{output}"));

    let mut body = Vec::new();
    let mut idx = start + 1;
    while idx < lines.len() && !lines[idx].is_empty() {
        body.push(lines[idx].to_string());
        idx += 1;
    }
    // `section()` ends a section with one blank line and the next section
    // opens with its own banner. If anything else follows the blank line the
    // block is longer than this function thinks and every "no line contains"
    // assertion below it would be reading a truncated block.
    //
    // When nothing follows the blank line there is nothing to check and
    // nothing can have been dropped: the loop above consumed every line up to
    // it. The guard is therefore complete even though it looks conditional,
    // which is worth saying because the SELinux block is not the last section
    // today and a reader cannot tell from here what happens if it becomes one.
    if idx + 1 < lines.len() {
        let next = lines[idx + 1];
        assert!(
            next.starts_with(SECTION_BANNER_PREFIX),
            "the blank line after the SELinux block is not a section terminator; \
             the next line is {next:?}, so the block was truncated"
        );
    }
    assert!(
        !body.is_empty(),
        "the SELinux section rendered an empty body"
    );
    body
}

/// One `RUN` of the section.
pub struct RunInstruction {
    /// The instruction as rendered, its lines rejoined with `\n`.
    pub rendered: String,
    /// What a shell runs for it: the keyword removed and every
    /// `\`-continuation folded away, the way the Containerfile parser folds
    /// them (the backslash and the newline go, the continuation line's own
    /// leading whitespace stays).
    pub command: String,
}

/// Every `RUN` of the section, in order.
///
/// Total over the section: a line that is neither blank, nor a comment, nor
/// a `COPY`, nor part of a `RUN` is a panic rather than a skip, so a line
/// the parser would run is never dropped from what the tests read.
pub fn run_instructions(block: &[String]) -> Vec<RunInstruction> {
    let mut runs: Vec<Vec<String>> = Vec::new();
    let mut open = false;

    for line in block {
        if open {
            assert!(
                !line.trim_start().starts_with('#'),
                "comment line inside a RUN continuation: {line:?}. A build's parser \
                 drops it, so the executed command would differ from the rendered one."
            );
            let last = runs.last_mut().expect("a RUN is open");
            open = line.ends_with('\\');
            last.push(line.clone());
            continue;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') || line.starts_with("COPY ")
        {
            continue;
        }
        assert!(
            line.starts_with("RUN "),
            "unclassifiable line in the SELinux section: {line:?}. Only blank lines, \
             comments, COPY and RUN instructions are understood here."
        );
        open = line.ends_with('\\');
        runs.push(vec![line.clone()]);
    }
    assert!(
        !open,
        "the SELinux section ends inside a `\\` continuation; the last RUN is unterminated"
    );

    runs.into_iter()
        .map(|lines| RunInstruction {
            rendered: lines.join("\n"),
            command: fold_continuations(&lines),
        })
        .collect()
}

/// The commands the section's `RUN`s run, in order: each `RUN` split at its
/// `&&`s.
pub fn block_commands(snap: &InspectionSnapshot) -> Vec<String> {
    let output = containerfile::render_containerfile(snap, None, None);
    run_instructions(&selinux_block(&output))
        .iter()
        .flat_map(|run| {
            run.command
                .split(" && ")
                .map(|c| c.trim().to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn fold_continuations(lines: &[String]) -> String {
    let mut cmd = String::new();
    for (i, line) in lines.iter().enumerate() {
        let text = if i == 0 {
            line.strip_prefix("RUN ").expect("a RUN instruction")
        } else {
            line.as_str()
        };
        match text.strip_suffix('\\') {
            Some(head) => cmd.push_str(head),
            None => cmd.push_str(text),
        }
    }
    cmd
}

// ---------------------------------------------------------------------------
// Expected commands
// ---------------------------------------------------------------------------

/// Canonical order of the flags a label command carries: `-f`, `-r`, `-s`,
/// `-t`, the man page's letter order. Written down here so it is arbitrary
/// in one place rather than per call site.
pub const FLAG_ORDER: &[&str] = &["-f", "-r", "-s", "-t"];

/// The label command for `spec` (written as the shell reads it, quoted or
/// bare) with `args`.
pub fn label_command(spec_word: &str, args: &str) -> String {
    format!("semanage fcontext -a {args} {spec_word}")
}

/// The equivalence command for `subject = labeled_like`, both bare.
pub fn equivalence_command(subject: &str, labeled_like: &str) -> String {
    format!("semanage fcontext -a -e {labeled_like} {subject}")
}

/// A RHEL bootc base whose `/srv` is a link to `var/srv`, with `selinux`
/// for its SELinux facts and `policycoreutils-python-utils` installed.
pub fn srv_base(
    selinux: inspectah_core::baseline::BaseSelinux,
) -> inspectah_core::baseline::BaselineData {
    use inspectah_core::baseline::{BasePath, BaselineData, BaselinePackageEntry};
    use inspectah_core::types::destination::Destination;
    BaselineData {
        image_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        packages: [(
            SEMANAGE_PACKAGE.to_string(),
            BaselinePackageEntry {
                name: SEMANAGE_PACKAGE.into(),
                epoch: None,
                version: "3.11".into(),
                release: "1.el10".into(),
                arch: "noarch".into(),
            },
        )]
        .into_iter()
        .collect(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: inspectah_core::types::os::OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            id: "rhel".into(),
            version_id: "10.2".into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: [(
            Destination::new("/srv").expect("a path"),
            BasePath::DirectoryLink {
                target: "var/srv".into(),
            },
        )]
        .into_iter()
        .collect(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux,
    }
}

/// `snap` on [`srv_base`] with an empty SELinux store and `SELINUX=enforcing`
/// in its config, as a RHEL 10 base ships it.
pub fn on_srv_base(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    snap.baseline = srv_base(inspectah_core::baseline::BaseSelinux {
        configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
        ..Default::default()
    });
    snap.target_image = inspectah_core::test_support::target_for(&snap.baseline.release);
    snap
}

// ---------------------------------------------------------------------------
// The semanage package and the unrenderable form
// ---------------------------------------------------------------------------

/// The line the package carries in the main install `RUN`'s name list
/// when the SELinux settings need `semanage` and the base may lack it
/// (containerfile simplification spec § 7.7).
pub const SEMANAGE_NAME_LINE: &str = "    policycoreutils-python-utils \\";

/// The package `semanage` comes from. Named because three separate rules are
/// about where this string may and may not appear.
pub const SEMANAGE_PACKAGE: &str = "policycoreutils-python-utils";

/// The opening of the one-line FIXME a refused file context rule gets.
pub const FCONTEXT_FIXME: &str = "# FIXME: file context rule not carried: ";

/// The FIXME for a rule whose only failing operand is `offending`, as far as
/// the operand: quoted with Rust's `Debug` escaping.
pub fn fcontext_fixme(offending: &str) -> String {
    format!("{FCONTEXT_FIXME}{offending:?}")
}

// ---------------------------------------------------------------------------
// § 5.1 prose
// ---------------------------------------------------------------------------

/// The `# NOTE:` caveat a `SemanageList` source puts before the first rule.
pub const SEMANAGE_LIST_NOTE: &str = "# NOTE: rule order comes from a sorted listing, not insertion order; if two expressions overlap, reorder so the intended winner is last.";

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Every snapshot fixture under `testdata/fixtures` at the current schema,
/// by path. Older-schema fixtures exist to be refused, and JSON files that
/// are not snapshots have no `schema_version`.
// Reads the repository's recorded fixtures, not host files.
#[allow(clippy::disallowed_methods)]
pub fn renderable_fixtures() -> Vec<(String, InspectionSnapshot)> {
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
            if version != Some(u64::from(inspectah_core::snapshot::SCHEMA_VERSION)) {
                continue;
            }
            let name = path
                .strip_prefix(&root)
                .expect("under the fixture directory")
                .to_string_lossy()
                .into_owned();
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
