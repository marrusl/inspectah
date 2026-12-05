//! Shared fixtures and parsing helpers for the SELinux block tests.
//!
//! Two test targets read this module: `smoke_render.rs`, which compares the
//! rendered block against the § 5.1 text, and `selinux_block_shell_test.rs`,
//! which executes the block's commands under a stub `semanage`. The file
//! context rules run as steps of the staged script
//! (`render::selinux::FCONTEXT_SCRIPT`), which the block copies and runs with
//! one `RUN`; the other commands are `RUN`s of the block itself. Both tests
//! read the commands in the order a build runs them, through
//! [`block_runs`], so how a `RUN` and a script step are split out lives here
//! once.

#![allow(dead_code)]

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextSource, SelinuxContext, SelinuxPortLabel,
    SelinuxSection,
};
use inspectah_pipeline::render::{containerfile, selinux};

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
        mode: "enforcing".into(),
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

/// One command the block runs: a `RUN` instruction of the block, or one step
/// of the file context script the block's script `RUN` runs.
pub struct RunInstruction {
    /// The instruction or step as rendered, its lines rejoined with `\n`,
    /// comments excluded. This is what § 8.9's whole-body comparison compares.
    pub rendered: String,
    /// What a shell runs for it: for a `RUN`, the keyword removed and every
    /// `\`-continuation folded away, the way the Containerfile parser folds
    /// them (the backslash and the newline go, the continuation line's own
    /// leading whitespace stays); for a script step, the step under the
    /// script's strict mode ([`SCRIPT_MODE`]).
    pub command: String,
}

/// The strict mode the file context script sets before its first step.
pub const SCRIPT_MODE: &str = "set -euo pipefail";

/// Every `RUN` of the block, in order.
///
/// Total over the block: a line that is neither blank, nor a comment, nor part
/// of a `RUN` is a panic rather than a skip. A dropped line is an injected
/// line the executed-shell test would never run, which is exactly the failure
/// this test suite exists to catch.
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
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if *line == script_copy_line() {
            continue;
        }
        assert!(
            line.starts_with("RUN "),
            "unclassifiable line in the SELinux block: {line:?}. Only blank lines, \
             comments, the script's COPY and RUN instructions are understood here."
        );
        open = line.ends_with('\\');
        runs.push(vec![line.clone()]);
    }
    assert!(
        !open,
        "the SELinux block ends inside a `\\` continuation; the last RUN is unterminated"
    );

    runs.into_iter()
        .map(|lines| RunInstruction {
            rendered: lines.join("\n"),
            command: fold_continuations(&lines),
        })
        .collect()
}

/// The body lines of the Security & Access Control section with the script's
/// `RUN` replaced, in place, by the script's lines after its header: the
/// block as a reader follows it through to what the build runs. Text checks
/// that ask what the block does read this; [`selinux_block`] is the
/// Containerfile alone.
pub fn expanded_block(snap: &InspectionSnapshot) -> Vec<String> {
    let output = containerfile::render_containerfile(snap, None, None);
    let mut lines = Vec::new();
    for line in selinux_block(&output) {
        if line == SCRIPT_RUN {
            let script = selinux::fcontext_script(snap)
                .expect("the block runs the script, so the snapshot has one");
            let rest = script
                .strip_prefix(SCRIPT_HEADER)
                .expect("the script opens with its header");
            lines.extend(rest.lines().filter(|l| !l.is_empty()).map(str::to_string));
        } else {
            lines.push(line);
        }
    }
    lines
}

/// The block's line that copies the file context script into the build.
pub fn script_copy_line() -> String {
    format!("COPY {} {SCRIPT_IN_IMAGE}", selinux::FCONTEXT_SCRIPT)
}

/// Where the block copies the script, and the one `RUN` that runs it.
pub const SCRIPT_IN_IMAGE: &str = "/tmp/apply-file-contexts.sh";
pub const SCRIPT_RUN: &str =
    "RUN bash /tmp/apply-file-contexts.sh && rm /tmp/apply-file-contexts.sh";

/// The opening of the file context script, through its strict mode.
pub const SCRIPT_HEADER: &str = "#!/bin/bash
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
set -euo pipefail";

/// The steps of the file context script, in order: blocks of the script
/// separated by blank lines, comment lines dropped, the header checked whole
/// and skipped, and a block of comments alone (a paragraph) skipped.
pub fn script_steps(script: &str) -> Vec<RunInstruction> {
    let rest = script
        .strip_prefix(SCRIPT_HEADER)
        .unwrap_or_else(|| panic!("the script does not open with its header:\n{script}"));
    rest.split("\n\n")
        .filter_map(|block| {
            let lines: Vec<&str> = block
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                .collect();
            (!lines.is_empty()).then(|| {
                let rendered = lines.join("\n");
                RunInstruction {
                    command: command_of(&rendered),
                    rendered,
                }
            })
        })
        .collect()
}

/// Render the block for a snapshot and split out the commands a build runs,
/// in order: each `RUN` of the block, with the script's `RUN` replaced by the
/// script's steps.
pub fn block_runs(snap: &InspectionSnapshot) -> Vec<RunInstruction> {
    let output = containerfile::render_containerfile(snap, None, None);
    let mut runs = Vec::new();
    for run in run_instructions(&selinux_block(&output)) {
        if run.rendered == SCRIPT_RUN {
            let script = selinux::fcontext_script(snap)
                .expect("the block runs the script, so the snapshot has one");
            runs.extend(script_steps(&script));
        } else {
            runs.push(run);
        }
    }
    runs
}

/// What a shell runs for one rendered command: a `RUN` folded into the
/// command a build hands to `/bin/sh -c`, or a script step under the script's
/// strict mode. Lets the executed-shell test run a body it built itself,
/// which is how § 8.9's negative case gets a round 2 `echo` diagnostic in
/// front of a shell.
pub fn command_of(rendered: &str) -> String {
    if rendered.starts_with("RUN ") {
        let lines: Vec<String> = rendered.lines().map(|l| l.to_string()).collect();
        fold_continuations(&lines)
    } else {
        format!("{SCRIPT_MODE}\n{rendered}")
    }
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
// Expected bodies — the § 3.1 templates, transcribed, with holes
// ---------------------------------------------------------------------------

/// Canonical order of the flags a rule 1 `-a`/`-m` carries: `-f`, `-r`, `-s`,
/// `-t`. No spec section fixes it. `-f` leads so that the `-d`'s argument list
/// (`-f` and the spec, nothing else) is a prefix of the `-a`'s; the rest take
/// the man page's letter order. Arbitrary, and written down here so it is
/// arbitrary in one place rather than per call site.
pub const FLAG_ORDER: &[&str] = &["-f", "-r", "-s", "-t"];

/// § 3.1 rule 1, transcribed from the spec. `@D_ARGS@` is what the `-d`
/// carries beyond the spec (`" -f d"` or nothing), `@AM_ARGS@` the arguments
/// the `-a` and the `-m` share.
/// The `semanage fcontext -d -e` a diagnostic tells the operator to run needs
/// both operands: measured on rhel9/rhel-bootc:9.8 (2026-10-28), the one-operand
/// form answers with a `KeyError` and exits 1. Rule 1 does not capture the
/// equivalence's target, so its own diagnostic names it as a placeholder.
const RULE1_TEMPLATE: &str = r#"spec='@SPEC@'
eqs="$(semanage fcontext -l -C)" || { printf 'FIXME: could not list the target file contexts before replaying the rule for %s; fix semanage in the base, or exclude this rule, then rebuild\n' "$spec" >&2; exit 1; }
subjects="$(printf '%s\n' "$eqs" | awk '$2 == "=" { print $1 }')"
if grep -qxF -- "$spec" <<<"$subjects"; then
  printf 'FIXME: skipped the file context rule for %s; the target maps that path as an equivalence, which semanage fcontext -d would delete instead of a label; delete it with semanage fcontext -d -e <its target> %s, or exclude this rule, then rebuild\n' "$spec" "$spec" >&2
else
  semanage fcontext -d@D_ARGS@ "$spec" 2>/dev/null || true
  semanage fcontext -a @AM_ARGS@ "$spec" \
    || semanage fcontext -m @AM_ARGS@ "$spec"
fi"#;

/// § 3.1 rule 2, transcribed from the spec, with the listing capture the spec
/// omits.
///
/// The spec omits it because `add_equal` is said to refuse a duplicate
/// subject, so a failed listing would stop the build on semanage's own
/// message. Measured false on rhel9/rhel-bootc:9.8 with libsemanage-3.6-5
/// (2026-10-28): the `-a -e` prints "Equivalence class for /var/srv already
/// exists, modifying instead" and exits 0, destroying the operator's
/// equivalence. The capture is rule 1's, applied symmetrically.
const RULE2_TEMPLATE: &str = r#"eqs="$(semanage fcontext -l -C)" || { printf 'FIXME: could not list the target file contexts before adding the equivalence for %s; fix semanage in the base, or exclude this rule, then rebuild\n' '@SUBJECT@' >&2; exit 1; }
eq="$(printf '%s\n' "$eqs" | awk -v s='@SUBJECT@' '$2 == "=" && $1 == s { print $3 }')"
if [ -z "$eq" ]; then
  semanage fcontext -a -e '@LABELED_LIKE@' '@SUBJECT@'
elif [ "$eq" != '@LABELED_LIKE@' ]; then
  printf 'FIXME: %s is already equivalent to %s on the target, not %s; delete that equivalence with semanage fcontext -d -e %s %s, or exclude this rule, then rebuild\n' '@SUBJECT@' "$eq" '@LABELED_LIKE@' "$eq" '@SUBJECT@' >&2
  exit 1
fi"#;

/// The rule 1 body for a rule whose `-d` carries `d_args` and whose `-a`/`-m`
/// carry `am_args`.
pub fn rule1_rendered(spec: &str, d_args: &str, am_args: &str) -> String {
    RULE1_TEMPLATE
        .replace("@D_ARGS@", d_args)
        .replace("@AM_ARGS@", am_args)
        .replace("@SPEC@", spec)
}

/// The rule 2 body for an equivalence.
pub fn rule2_rendered(subject: &str, labeled_like: &str) -> String {
    RULE2_TEMPLATE
        .replace("@LABELED_LIKE@", labeled_like)
        .replace("@SUBJECT@", subject)
}

/// The `printf` line of a rule 2 body, the half the § 8.9 negative case
/// substitutes away.
pub fn rule2_printf_line(subject: &str, labeled_like: &str) -> String {
    format!(
        "  printf 'FIXME: %s is already equivalent to %s on the target, not %s; delete that equivalence with semanage fcontext -d -e %s %s, or exclude this rule, then rebuild\\n' '{subject}' \"$eq\" '{labeled_like}' \"$eq\" '{subject}' >&2"
    )
}

/// The round 2 diagnostic the spec replaced: one `echo` over a double-quoted
/// string with the operands interpolated into it. § 8.9 substitutes this for
/// the `printf` line and requires the whole-body comparison to reject it.
pub fn rule2_echo_line(subject: &str, labeled_like: &str) -> String {
    format!(
        "  echo \"FIXME: {subject} is already equivalent to $eq on the target, not {labeled_like}; delete that equivalence with semanage fcontext -d -e $eq {subject}, or exclude this rule, then rebuild\" >&2"
    )
}

/// A rule 2 body with the round 2 `echo` diagnostic in place of the `printf`.
pub fn rule2_rendered_round2_echo(subject: &str, labeled_like: &str) -> String {
    let good = rule2_rendered(subject, labeled_like);
    let printf_line = rule2_printf_line(subject, labeled_like);
    assert!(
        good.contains(&printf_line),
        "the rule 2 template no longer holds the printf line this substitution replaces"
    );
    good.replace(&printf_line, &rule2_echo_line(subject, labeled_like))
}

// ---------------------------------------------------------------------------
// The install precondition and the unrenderable form
// ---------------------------------------------------------------------------

/// § 3.1's install precondition: two comment lines and one `RUN`.
///
/// The `RUN` carries the cleanup every other `dnf install` in
/// `containerfile.rs` carries. Measured on rhel9/rhel-bootc:9.8 (2026-10-28):
/// without it the layer is 617 MB for a 10.9 MB payload, 533 MB of it
/// `/var/cache/dnf`, which `bootc install` writes to the machine's persistent
/// `/var`. Index 2 is the `RUN` line that names the package, which is what
/// the positional assertions look for.
pub const INSTALL_PRECONDITION: &[&str] = &[
    "# The file context and port rules below need semanage, which this base does not",
    "# carry; policycoreutils-python-utils provides it.",
    "RUN dnf install -y policycoreutils-python-utils \\",
    "    && dnf clean all \\",
    "    && rm -rf \\",
    "        /var/cache/dnf \\",
    "        /var/lib/dnf/history* \\",
    "        /var/log/dnf* \\",
    "        /var/log/hawkey.log \\",
    "        /var/log/rhsm",
];

/// The package `semanage` comes from. Named because three separate rules are
/// about where this string may and may not appear.
pub const SEMANAGE_PACKAGE: &str = "policycoreutils-python-utils";

/// First line of § 5.1's two-line unrenderable form: the imperative, which the
/// § 5.6 wording rule puts ahead of the cause.
/// The parenthetical reads "when bootc pulls the image" where § 5.1 writes
/// "at deploy": the relabel happens at pull, measured on rhel9/rhel-bootc:9.8
/// (2026-10-28), and the count paragraph in the same block says so too.
pub const UNRENDERABLE_FIXME_INSTRUCTION: &str = "# FIXME: add this file context by hand with: RUN semanage fcontext -a -t <type> '<spec>' || semanage fcontext -m -t <type> '<spec>' (labels apply when bootc pulls the image; no restorecon needed)";

/// Prefix of the second line, which carries the cause.
pub const UNRENDERABLE_FIXME_CAUSE_PREFIX: &str = "#   the collected rule could not be rendered: ";

/// The two-line unrenderable form for one offending operand. The operand is
/// quoted with Rust's `Debug` escaping, the repo's existing convention for a
/// FIXME that has to show a byte single quotes do not make inert
/// (`containerfile.rs:1438`, `:1463`, `:1501`).
pub fn unrenderable_fixme(offending: &str) -> Vec<String> {
    vec![
        UNRENDERABLE_FIXME_INSTRUCTION.to_string(),
        format!("{UNRENDERABLE_FIXME_CAUSE_PREFIX}{offending:?}"),
    ]
}

// ---------------------------------------------------------------------------
// § 5.1 prose
// ---------------------------------------------------------------------------

/// The `# NOTE:` caveat a `SemanageList` source puts before the first rule.
pub const SEMANAGE_LIST_NOTE: &str = "# NOTE: rule order comes from a sorted listing, not insertion order; if two expressions overlap, reorder so the intended winner is last.";
