//! The SELinux block's commands, executed (spec § 8.9).
//!
//! Every other test in this suite reads the renderer's output. This one runs
//! it. Each case takes a command of the block, a `RUN` folded the way a build
//! folds it or a step of the file context script under the script's strict
//! mode, and hands it to `bash -c` (the script runs under `bash`) with a
//! `PATH` whose first entry holds a stub `semanage`. `awk`, `grep`, and
//! `printf` are the host's. A step run alone cannot show that a failing rule
//! stops the rules after it, so the whole-script cases at the end stage the
//! export's `selinux/apply-file-contexts.sh` and run it as the build does.
//!
//! **What makes an absence assertion mean something here.** Every case asserts
//! that no operand executed, and an absence is only evidence if the harness
//! can see a presence. Three things make that true:
//!
//! 1. Execution is measured by a side effect, never by text: the stub
//!    directory holds a `c6_exec` script that creates a file whose absolute
//!    path is baked into the script when the case writes it. No environment
//!    variable can misdirect it, and `C6_EXECUTED` appearing in stderr as data
//!    cannot be mistaken for a run.
//! 2. Operands that would execute something name `c6_exec`, not `id`. An
//!    operand that runs `id` leaves no file behind, so a case built on one
//!    asserts the absence of something that could never have appeared.
//! 3. Each case asserts the block's command inventory before it runs anything.
//!    A renderer that refuses the rule and emits a comment leaves nothing to
//!    execute, and without the inventory check every absence assertion below
//!    would hold against it.
//!
//! [`selinux_round_2_echo_diagnostic_executes_the_operands`] is the paired positive:
//! the same harness, the same operands, the round 2 `echo` diagnostic the spec
//! rejected, and the marker file present.
//!
//! **What this harness is not evidence of.** [`Harness::with_store`] models
//! three behaviours of the real `semanage` that decide whether a rule is safe:
//! that `-a -e` on a subject already in the store rewrites it and exits 0,
//! that `-a` and `-m` refuse a file context under an equivalence subject, and
//! what the store looks like after each. Every one of those is a
//! **transcription of a measurement**, carried with its base image, package
//! version and date at the rule that implements it. A green suite therefore
//! proves the renderer is consistent with that model, not with `semanage`. If
//! the model is wrong, the renderer and the test are wrong together and
//! silently, which is exactly how a committed test came to assert that rule 2
//! should add an equivalence it could not read first. These stubs are good
//! regression tests and are not evidence for the original decision: merge gate
//! B1's run against the real base is. If B1 contradicts a rule here, the rule
//! changes with the renderer.

use crate::selinux_support as sel;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::selinux::FcontextFileType;
use inspectah_pipeline::render::selinux;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// `HOME` in every case's environment, so an operand carrying `$HOME` has one
/// expected expansion when a buggy renderer lets it expand.
const FIXED_HOME: &str = "/c6-home";

/// The file `c6_exec` creates. Its absence is the claim every case makes.
const EXEC_MARKER: &str = "C6_EXECUTED";

/// The `semanage fcontext -l -C` call, logged like any other.
const LISTING_CALL: &[&str] = &["fcontext", "-l", "-C"];

const HTTPD_TYPE: &str = "httpd_sys_content_t";

/// The two operands § 8.9 runs the equivalence form with: every byte an
/// equivalence operand is allowed to carry that a shell would act on.
const SHELL_SUBJECT: &str = "/literal/`printf${IFS}C6_EXECUTED`";
const SHELL_LABELED_LIKE: &str = "/l{a,b}$HOME`c6_exec`";

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    dir: TempDir,
}

struct Outcome {
    status: i32,
    stdout: String,
    stderr: String,
    /// The stub's argv log, one argument per line, across every call.
    argv: Vec<String>,
    /// Whether `c6_exec` ran.
    executed: bool,
    /// The stub's listing file after the run. Under
    /// [`Harness::with_store`] this is target state a command can destroy,
    /// and asserting it unchanged is the only check that sees the
    /// destruction rather than the text that would have caused it.
    store: String,
}

impl Harness {
    /// `listing` is what the stub prints for `fcontext -l -C`; `listing_exit`
    /// is the status it returns for that call and `add_exit` the status it
    /// returns for any `fcontext -a`.
    fn new(listing: &str, listing_exit: i32, add_exit: i32) -> Self {
        let template = format!(
            "#!/bin/sh\n\
             for a in \"$@\"; do\n\
             \x20 printf '%s\\n' \"$a\" >> '@LOG@'\n\
             done\n\
             if [ \"$1\" = fcontext ] && [ \"$2\" = -l ] && [ \"$3\" = -C ]; then\n\
             \x20 cat '@LISTING@'\n\
             \x20 exit {listing_exit}\n\
             fi\n\
             if [ \"$2\" = -a ]; then\n\
             \x20 exit {add_exit}\n\
             fi\n\
             exit 0\n",
        );
        Self::build(listing, &template)
    }

    /// The store-modelling stub ([`STORE_STUB`]): the listing file is target
    /// state the command under test can destroy, and `Outcome::store` is what
    /// it looks like afterwards.
    fn with_store(listing: &str, listing_exit: i32) -> Self {
        Self::build(
            listing,
            &STORE_STUB.replace("@LISTING_EXIT@", &listing_exit.to_string()),
        )
    }

    /// A stub whose listing is empty and whose `fcontext -a` and `-m` exit 1
    /// when their last argument, the spec or subject, is `failing`: the rule
    /// for `failing` fails its add whatever form it takes, and every other
    /// rule succeeds.
    fn failing(failing: &str) -> Self {
        Self::build("", &FAILING_STUB.replace("@FAIL@", failing))
    }

    /// The temp dir, the listing file, the argv log and the `c6_exec` marker
    /// script, with `@LOG@` and `@LISTING@` filled in the stub.
    fn build(listing: &str, semanage: &str) -> Self {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).expect("stub dir");

        let listing_path = dir.path().join("listing");
        fs::write(&listing_path, listing).expect("listing");

        let argv_log = dir.path().join("argv.log");
        let marker = dir.path().join(EXEC_MARKER);

        write_script(
            &bin.join("semanage"),
            &semanage
                .replace("@LOG@", &argv_log.display().to_string())
                .replace("@LISTING@", &listing_path.display().to_string()),
        );
        // The marker path is a literal in the script, not a lookup. A case
        // whose environment lost a variable would otherwise write the marker
        // somewhere the assertion never looks and report a false absence.
        write_script(
            &bin.join("c6_exec"),
            &format!("#!/bin/sh\n: > '{}'\n", marker.display()),
        );

        Harness { dir }
    }

    fn run(&self, command: &str) -> Outcome {
        let bin = self.dir.path().join("bin");
        let host_path = std::env::var("PATH").unwrap_or_default();
        // The command goes in as one argument. Re-quoting it through another
        // shell would be a second parse the real build never performs.
        let out = Command::new("bash")
            .arg("-c")
            .arg(command)
            .env("PATH", format!("{}:{host_path}", bin.display()))
            .env("HOME", FIXED_HOME)
            .current_dir(self.dir.path())
            .output()
            .expect("run the rendered command");

        let argv = fs::read_to_string(self.dir.path().join("argv.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.to_string())
            .collect();

        Outcome {
            status: out.status.code().expect("the shell exited normally"),
            stdout: String::from_utf8(out.stdout).expect("utf-8 stdout"),
            stderr: String::from_utf8(out.stderr).expect("utf-8 stderr"),
            argv,
            executed: self.dir.path().join(EXEC_MARKER).exists(),
            store: fs::read_to_string(self.dir.path().join("listing")).unwrap_or_default(),
        }
    }

    /// Stage the export's file context script for `snap`, with the writer
    /// both export paths call, and run it whole the way the block's `RUN`
    /// does: `bash <script>`, one process for every step.
    fn run_script(&self, snap: &InspectionSnapshot) -> Outcome {
        let export = self.dir.path().join("export");
        selinux::write_fcontext_script(snap, &export).expect("stage the script");
        let script = export.join(selinux::FCONTEXT_SCRIPT);
        assert!(script.exists(), "the snapshot staged no script");
        self.run(&format!("bash '{}'", script.display()))
    }

    /// Run a script text the test built itself, whole, as [`Self::run_script`]
    /// runs the staged one.
    fn run_script_text(&self, text: &str) -> Outcome {
        let script = self.dir.path().join("edited.sh");
        fs::write(&script, text).expect("write the script");
        self.run(&format!("bash '{}'", script.display()))
    }
}

/// A `semanage` stub whose listing file is the **store**: `-a -e` writes to
/// it, and `-a`/`-m` refuse a file context that sits under one of its
/// subjects. Both are transcriptions of measurements; see the module doc for
/// what that makes this evidence of.
const STORE_STUB: &str = r#"#!/bin/sh
for a in "$@"; do
  printf '%s\n' "$a" >> '@LOG@'
done
if [ "$1" = fcontext ] && [ "$2" = -l ] && [ "$3" = -C ]; then
  # A listing that fails produces no usable table, which is the whole
  # condition the capture exists for; a stub that printed the store and then
  # exited nonzero would leave `$eqs` populated and test nothing. It is
  # silent on stderr too, so a case's stderr assertion reads only the
  # renderer's own diagnostic.
  if [ @LISTING_EXIT@ -ne 0 ]; then
    exit @LISTING_EXIT@
  fi
  cat '@LISTING@'
  exit 0
fi
# Measured on registry.redhat.io/rhel9/rhel-bootc:9.8, libsemanage-3.6-5.el9_6,
# 2026-10-28: `semanage fcontext -a -e <labeled_like> <subject>` does NOT
# refuse a subject the store already holds. It prints "Equivalence class for
# <subject> already exists, modifying instead", rewrites the mapping, and
# exits 0. The spec assumed the opposite, which is why rule 2 now reads the
# store before it branches.
if [ "$1" = fcontext ] && [ "$2" = -a ] && [ "$3" = -e ]; then
  rewritten=''
  found=0
  while IFS= read -r line; do
    case "$line" in
      "$5 = "*)
        rewritten="$rewritten$5 = $4
"
        found=1
        ;;
      *)
        rewritten="$rewritten$line
"
        ;;
    esac
  done < '@LISTING@'
  if [ "$found" = 1 ]; then
    printf '%s' "$rewritten" > '@LISTING@'
    echo "Equivalence class for $5 already exists, modifying instead"
    exit 0
  fi
  printf '%s%s = %s\n' "$rewritten" "$5" "$4" > '@LISTING@'
  exit 0
fi
# Measured on the same image and date: with `/var/srv = /srv` in the store,
# `semanage fcontext -a -t <type> "/var/srv/data(/.*)?"` exits 1 with
# "ValueError: File spec ... conflicts with equivalency rule", and the `-m`
# does the same. That pair is why the renderer refuses such a rule instead of
# emitting it.
if [ "$1" = fcontext ] && { [ "$2" = -a ] || [ "$2" = -m ]; }; then
  spec=''
  for a in "$@"; do
    spec="$a"
  done
  while IFS= read -r line; do
    sub=${line%% = *}
    tgt=${line#* = }
    case "$spec" in
      "$sub"/*)
        echo "ValueError: File spec $spec conflicts with equivalency rule '$sub $tgt';" >&2
        exit 1
        ;;
    esac
  done < '@LISTING@'
fi
exit 0
"#;

/// A `semanage` stub for [`Harness::failing`]: it logs every call, lists
/// nothing, and refuses an add or modify of the `@FAIL@` spec or subject.
const FAILING_STUB: &str = r#"#!/bin/sh
for a in "$@"; do
  printf '%s\n' "$a" >> '@LOG@'
done
if [ "$1" = fcontext ] && [ "$2" = -l ] && [ "$3" = -C ]; then
  cat '@LISTING@'
  exit 0
fi
last=''
for a in "$@"; do
  last="$a"
done
if [ "$1" = fcontext ] && { [ "$2" = -a ] || [ "$2" = -m ]; } && [ "$last" = '@FAIL@' ]; then
  exit 1
fi
exit 0
"#;

fn write_script(path: &Path, body: &str) {
    fs::write(path, body).expect("write stub");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod stub");
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// The assertion every case makes: exit status, whole argv log, exact stdout
/// and stderr, and no execution.
#[track_caller]
fn assert_outcome(
    case: &str,
    got: &Outcome,
    status: i32,
    stdout: &str,
    stderr: &str,
    log: &[&str],
) {
    // First, so that a regression which runs an operand says so. Every
    // realistic one also changes stdout, stderr or argv, and whichever
    // assertion fires first is the sentence the next reader starts from.
    assert!(
        !got.executed,
        "{case}: an operand executed — the {EXEC_MARKER} marker exists"
    );
    assert_eq!(got.stdout, stdout, "{case}: stdout");
    assert_eq!(got.stderr, stderr, "{case}: stderr");
    assert_eq!(got.argv, argv(log), "{case}: argv log");
    assert_eq!(got.status, status, "{case}: exit status");
}

// ---------------------------------------------------------------------------
// Command selection, with the inventory asserted
// ---------------------------------------------------------------------------

/// The block's `RUN` commands with the install precondition's own dropped.
///
/// Panics when none is left: a case whose rule the renderer refused has
/// nothing to execute, and every absence assertion it makes would hold for the
/// wrong reason.
fn rule_commands(snap: &InspectionSnapshot) -> Vec<String> {
    let commands: Vec<String> = sel::block_runs(snap)
        .into_iter()
        .map(|r| r.command)
        // The precondition's own `RUN`, whose folded command carries the
        // package install and its cleanup.
        .filter(|c| !c.starts_with("dnf install -y policycoreutils-python-utils"))
        .collect();
    assert!(
        !commands.is_empty(),
        "the block rendered no rule command to execute"
    );
    commands
}

/// A script step's command without the strict mode line it runs under.
fn step_body(command: &str) -> &str {
    command
        .strip_prefix(sel::SCRIPT_MODE)
        .and_then(|rest| rest.strip_prefix('\n'))
        .unwrap_or(command)
}

/// The single rule 1 (`Label`/`Unlabel`) command of a fixture.
fn rule1_command(snap: &InspectionSnapshot) -> String {
    let mut found: Vec<String> = rule_commands(snap)
        .into_iter()
        .filter(|c| step_body(c).starts_with("spec="))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected exactly one rule 1 command, got {found:#?}"
    );
    found.pop().expect("one command")
}

/// The single rule 2 (equivalence) command of a fixture.
fn rule2_command(snap: &InspectionSnapshot) -> String {
    // Rule 2 opens with the listing capture, `eqs=`, and derives `eq=` from
    // it on the next line.
    let mut found: Vec<String> = rule_commands(snap)
        .into_iter()
        .filter(|c| step_body(c).starts_with("eqs="))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected exactly one rule 2 command, got {found:#?}"
    );
    found.pop().expect("one command")
}

fn label_command(spec: &str, file_type: FcontextFileType) -> String {
    rule1_command(&sel::snapshot_rules(vec![sel::label(
        spec, file_type, HTTPD_TYPE,
    )]))
}

fn equivalence_command(subject: &str, labeled_like: &str) -> String {
    rule2_command(&sel::snapshot_rules(vec![sel::equivalence(
        subject,
        labeled_like,
    )]))
}

// ---------------------------------------------------------------------------
// Expected diagnostics
// ---------------------------------------------------------------------------

/// The `semanage fcontext -d -e` these diagnostics name carries both
/// operands: the one-operand form answers with a `KeyError` (measured on
/// rhel9/rhel-bootc:9.8, 2026-10-28). Rule 1 does not capture the
/// equivalence's target, so its own diagnostic leaves that operand as a
/// placeholder.
fn conflict_diagnostic(subject: &str, listed: &str, labeled_like: &str) -> String {
    format!(
        "FIXME: {subject} is already equivalent to {listed} on the target, not {labeled_like}; \
         delete that equivalence with semanage fcontext -d -e {listed} {subject}, or exclude \
         this rule, then rebuild\n"
    )
}

fn skip_diagnostic(spec: &str) -> String {
    format!(
        "FIXME: skipped the file context rule for {spec}; the target maps that path as an \
         equivalence, which semanage fcontext -d would delete instead of a label; delete it \
         with semanage fcontext -d -e <its target> {spec}, or exclude this rule, then rebuild\n"
    )
}

/// The diagnostic rule 2 prints when it cannot read the target's equivalence
/// table. Rule 1's equivalent is [`listing_failure_diagnostic`].
fn equivalence_listing_failure_diagnostic(subject: &str) -> String {
    format!(
        "FIXME: could not list the target file contexts before adding the equivalence for \
         {subject}; fix semanage in the base, or exclude this rule, then rebuild\n"
    )
}

fn listing_failure_diagnostic(spec: &str) -> String {
    format!(
        "FIXME: could not list the target file contexts before replaying the rule for {spec}; \
         fix semanage in the base, or exclude this rule, then rebuild\n"
    )
}

// ---------------------------------------------------------------------------
// Rule 2: the equivalence form
// ---------------------------------------------------------------------------

#[test]
fn selinux_equivalence_absent_adds_it() {
    for (case, subject, labeled_like) in equivalence_operands() {
        let cmd = equivalence_command(subject, labeled_like);
        let got = Harness::new("", 0, 0).run(&cmd);
        assert_outcome(
            &format!("{case}/absent"),
            &got,
            0,
            "",
            "",
            &[
                LISTING_CALL,
                &["fcontext", "-a", "-e", labeled_like, subject],
            ]
            .concat(),
        );
    }
}

#[test]
fn selinux_equivalence_identical_mutates_nothing() {
    for (case, subject, labeled_like) in equivalence_operands() {
        let cmd = equivalence_command(subject, labeled_like);
        let listing = format!("{subject} = {labeled_like}\n");
        let got = Harness::new(&listing, 0, 0).run(&cmd);
        assert_outcome(&format!("{case}/identical"), &got, 0, "", "", LISTING_CALL);
    }
}

#[test]
fn selinux_equivalence_conflict_refuses_with_one_diagnostic() {
    const LISTED: &str = "/opt/srv";
    for (case, subject, labeled_like) in equivalence_operands() {
        let cmd = equivalence_command(subject, labeled_like);
        let listing = format!("{subject} = {LISTED}\n");
        let got = Harness::new(&listing, 0, 0).run(&cmd);
        assert_outcome(
            &format!("{case}/conflict"),
            &got,
            1,
            "",
            &conflict_diagnostic(subject, LISTED, labeled_like),
            LISTING_CALL,
        );
    }
}

/// The plain pair and the pair carrying every shell-looking byte an
/// equivalence operand may hold.
fn equivalence_operands() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("plain", "/var/srv", "/srv"),
        ("shell-looking", SHELL_SUBJECT, SHELL_LABELED_LIKE),
    ]
}

// ---------------------------------------------------------------------------
// § 8.9's negative case, which is also this harness's positive control
// ---------------------------------------------------------------------------

#[test]
fn selinux_round_2_echo_diagnostic_executes_the_operands() {
    const LISTED: &str = "/opt/srv";
    let body = sel::rule2_rendered_round2_echo(SHELL_SUBJECT, SHELL_LABELED_LIKE);
    let cmd = sel::command_of(&body);
    let listing = format!("{SHELL_SUBJECT} = {LISTED}\n");
    let got = Harness::new(&listing, 0, 0).run(&cmd);

    // The subject's backticks ran: `printf${IFS}C6_EXECUTED` collapsed to the
    // marker word inside the double-quoted string.
    assert!(
        got.stderr.contains("/literal/C6_EXECUTED"),
        "the round 2 diagnostic did not interpolate the subject: {:?}",
        got.stderr
    );
    assert!(
        got.stderr.contains(FIXED_HOME),
        "the round 2 diagnostic did not expand $HOME: {:?}",
        got.stderr
    );
    // And this is the harness proving it can see a run at all. Every absence
    // assertion in this file is read against this.
    assert!(
        got.executed,
        "the harness cannot detect execution: {EXEC_MARKER} absent after \
         an operand that calls c6_exec ran unquoted"
    );
}

// ---------------------------------------------------------------------------
// Rule 1: the label guard
// ---------------------------------------------------------------------------

/// Every spec § 8.9 replays the label guard with. `id` proves an operand's
/// bytes survive into argv; `c6_exec` proves they did not run.
fn guard_specs() -> Vec<&'static str> {
    vec![
        "/srv/www(/.*)?",
        r"/etc/foo\.conf",
        "/x/`id`",
        "/x/$(id)",
        "/x/`c6_exec`",
        "/x/$(c6_exec)",
    ]
}

#[test]
fn selinux_label_without_a_same_subject_equivalence_runs_the_triple() {
    for spec in guard_specs() {
        let cmd = label_command(spec, FcontextFileType::All);
        let got = Harness::new("", 0, 0).run(&cmd);
        assert_outcome(
            spec,
            &got,
            0,
            "",
            "",
            &[
                LISTING_CALL,
                &["fcontext", "-d", spec],
                &["fcontext", "-a", "-t", HTTPD_TYPE, spec],
            ]
            .concat(),
        );
    }
}

#[test]
fn selinux_label_falls_back_to_modify_when_add_fails() {
    for spec in guard_specs() {
        let cmd = label_command(spec, FcontextFileType::All);
        let got = Harness::new("", 0, 1).run(&cmd);
        assert_outcome(
            spec,
            &got,
            0,
            "",
            "",
            &[
                LISTING_CALL,
                &["fcontext", "-d", spec],
                &["fcontext", "-a", "-t", HTTPD_TYPE, spec],
                &["fcontext", "-m", "-t", HTTPD_TYPE, spec],
            ]
            .concat(),
        );
    }
}

#[test]
fn selinux_directory_rule_carries_the_file_type_flag_on_all_three_commands() {
    const SPEC: &str = "/x/`c6_exec`";
    let cmd = label_command(SPEC, FcontextFileType::Directory);
    let got = Harness::new("", 0, 1).run(&cmd);
    assert_outcome(
        SPEC,
        &got,
        0,
        "",
        "",
        &[
            LISTING_CALL,
            &["fcontext", "-d", "-f", "d", SPEC],
            &["fcontext", "-a", "-f", "d", "-t", HTTPD_TYPE, SPEC],
            &["fcontext", "-m", "-f", "d", "-t", HTTPD_TYPE, SPEC],
        ]
        .concat(),
    );
}

#[test]
fn selinux_label_on_a_same_subject_equivalence_is_skipped_without_mutation() {
    const SPEC: &str = "/var/srv";
    let listing = "/var/srv = /srv\n";
    let cases: Vec<(&str, InspectionSnapshot)> = vec![
        (
            "label",
            sel::snapshot_rules(vec![sel::label(SPEC, FcontextFileType::All, HTTPD_TYPE)]),
        ),
        (
            "unlabel",
            sel::snapshot_rules(vec![sel::unlabel(SPEC, FcontextFileType::All)]),
        ),
        (
            "label -f d",
            sel::snapshot_rules(vec![sel::label(
                SPEC,
                FcontextFileType::Directory,
                HTTPD_TYPE,
            )]),
        ),
    ];
    for (case, snap) in cases {
        let got = Harness::new(listing, 0, 0).run(&rule1_command(&snap));
        assert_outcome(case, &got, 0, "", &skip_diagnostic(SPEC), LISTING_CALL);
    }
}

#[test]
fn selinux_descendant_of_an_equivalence_subject_is_not_skipped() {
    // The guard is an exact-subject match, not a prefix match: `semanage
    // fcontext -d` only deletes an equivalence whose subject is the spec.
    const SPEC: &str = "/var/srv/www(/.*)?";
    let cmd = label_command(SPEC, FcontextFileType::All);
    let got = Harness::new("/var/srv = /srv\n", 0, 0).run(&cmd);
    assert_outcome(
        SPEC,
        &got,
        0,
        "",
        "",
        &[
            LISTING_CALL,
            &["fcontext", "-d", SPEC],
            &["fcontext", "-a", "-t", HTTPD_TYPE, SPEC],
        ]
        .concat(),
    );
}

#[test]
fn selinux_label_stops_the_build_when_the_listing_fails() {
    for spec in ["/x/$(id)", r"/etc/foo\.conf"] {
        let cmd = label_command(spec, FcontextFileType::All);
        let got = Harness::new("", 1, 1).run(&cmd);
        assert_outcome(
            spec,
            &got,
            1,
            "",
            &listing_failure_diagnostic(spec),
            LISTING_CALL,
        );
    }
}

/// **This case's expectation was reversed on measured evidence** (Collins,
/// 2026-10-28, on `registry.redhat.io/rhel9/rhel-bootc:9.8`). It previously
/// asserted that rule 2 adds the equivalence when the listing fails, on the
/// spec's premise that `add_equal` refuses a duplicate subject and the build
/// stops on semanage's own message. The real `semanage` does not refuse: with
/// `/var/srv = /opt/srv` already in the store it prints "Equivalence class
/// for /var/srv already exists, modifying instead" and exits 0, replacing the
/// operator's equivalence with no diagnostic. The stub cannot reproduce that,
/// which is why the previous expectation looked safe. Rule 2 now captures the
/// listing the way rule 1 does and stops the build instead of adding blind.
#[test]
fn selinux_equivalence_stops_the_build_when_the_listing_fails() {
    const SUBJECT: &str = "/var/srv";
    let cmd = equivalence_command(SUBJECT, "/srv");
    let got = Harness::new("", 1, 1).run(&cmd);
    assert_outcome(
        "equivalence/listing failure",
        &got,
        1,
        "",
        &equivalence_listing_failure_diagnostic(SUBJECT),
        LISTING_CALL,
    );
}

// ---------------------------------------------------------------------------
// Fix round 1: the unquoted operands, and the input the renderer cannot
// validate
// ---------------------------------------------------------------------------

/// Every command the original harness executed carried `-t` and nothing else,
/// because `label_command` builds its rule from `ctx()`, whose `system_u` and
/// `s0` are the two values § 5.1 suppresses `-s` and `-r` for. These are the
/// only operands the emitted command carries unquoted, so this is the one
/// case that hands them to a real shell. The values are unusual but legal:
/// a hostile one cannot be executed here, because the renderer refuses it
/// (`smoke_render.rs::selinux_hostile_context_tokens_reject_the_rule`).
#[test]
fn selinux_label_with_a_user_and_a_range_runs_them_as_argv_entries() {
    const SPEC: &str = "/x/`c6_exec`";
    const USER: &str = "user_u";
    const RANGE: &str = "s0-s0:c0.c1023";
    let snap = sel::snapshot_rules(vec![sel::label_with(
        SPEC,
        FcontextFileType::All,
        inspectah_core::types::selinux::SelinuxContext {
            user: USER.into(),
            role: "object_r".into(),
            type_: HTTPD_TYPE.into(),
            level: Some(RANGE.into()),
        },
    )]);
    let got = Harness::new("", 0, 0).run(&rule1_command(&snap));
    assert_outcome(
        "user and range",
        &got,
        0,
        "",
        "",
        &[
            LISTING_CALL,
            &["fcontext", "-d", SPEC],
            &[
                "fcontext", "-a", "-r", RANGE, "-s", USER, "-t", HTTPD_TYPE, SPEC,
            ],
        ]
        .concat(),
    );
}

/// The design has two untrusted inputs. The scanned host's data is validated
/// at render time; the **target's** `semanage fcontext -l -C` output cannot
/// be, because the renderer never sees it, and it flows into `$eqs` and
/// `$eq`. That is the whole reason § 3.1 rule 2 replaced a double-quoted
/// `echo` with a static `printf` taking operands as arguments. Every other
/// case in this file feeds a listing the test wrote with a benign value.
const HOSTILE_LISTED: &str = "/opt/`c6_exec`$(c6_exec)${IFS}";

#[test]
fn selinux_equivalence_conflict_with_a_hostile_target_listing() {
    const SUBJECT: &str = "/var/srv";
    const LABELED_LIKE: &str = "/srv";
    let cmd = equivalence_command(SUBJECT, LABELED_LIKE);
    let listing = format!("{SUBJECT} = {HOSTILE_LISTED}\n");
    let got = Harness::new(&listing, 0, 0).run(&cmd);
    assert_outcome(
        "hostile listing/conflict",
        &got,
        1,
        "",
        &conflict_diagnostic(SUBJECT, HOSTILE_LISTED, LABELED_LIKE),
        LISTING_CALL,
    );
}

#[test]
fn selinux_label_guard_reads_a_hostile_target_listing_inertly() {
    // The spec is the listing's subject, so the guard fires and the hostile
    // bytes have travelled through `$eqs`, awk, and grep to get there.
    const SPEC: &str = "/x/`c6_exec`";
    let listing = format!("{SPEC} = {HOSTILE_LISTED}\n");
    let cmd = label_command(SPEC, FcontextFileType::All);
    let got = Harness::new(&listing, 0, 0).run(&cmd);
    assert_outcome(
        "hostile listing/skip",
        &got,
        0,
        "",
        &skip_diagnostic(SPEC),
        LISTING_CALL,
    );
}

/// `-t '<<none>>'` is single-quoted in the renderer because `<<` unquoted
/// makes `/bin/sh` read a here-document delimited by `none`, which would
/// swallow the rest of the command. The render side pins the text; this is
/// the only case that hands the argument to a shell. The block's one other
/// `Unlabel` case takes the skip branch and logs no `-a` at all.
#[test]
fn selinux_unlabel_passes_the_none_type_as_one_argv_entry() {
    const SPEC: &str = "/x/`c6_exec`";
    let snap = sel::snapshot_rules(vec![sel::unlabel(SPEC, FcontextFileType::All)]);
    let got = Harness::new("", 0, 0).run(&rule1_command(&snap));
    assert_outcome(
        "unlabel",
        &got,
        0,
        "",
        "",
        &[
            LISTING_CALL,
            &["fcontext", "-d", SPEC],
            &["fcontext", "-a", "-t", "<<none>>", SPEC],
        ]
        .concat(),
    );
}

// ---------------------------------------------------------------------------
// Fix round 2: the two destructive paths, measured by state rather than text
// ---------------------------------------------------------------------------

/// R1's regression test, and the only one in this file that asserts target
/// **state** rather than the command that would have changed it.
///
/// The spec exempted rule 2 from rule 1's listing capture because `add_equal`
/// was said to refuse a duplicate subject. It does not. With the capture, a
/// failed listing stops the build and the store is untouched. Without it,
/// `$eq` is empty, the `-a -e` runs, and the stub (transcribing the measured
/// behaviour) rewrites `/var/srv = /opt/srv` to `/var/srv = /srv` and exits 0,
/// so the operator's equivalence is gone and the build succeeds. The old
/// committed test asserted that `-a -e` ran, which is the defect.
#[test]
fn selinux_equivalence_leaves_the_target_store_alone_when_the_listing_fails() {
    const SUBJECT: &str = "/var/srv";
    const STORE: &str = "/var/srv = /opt/srv\n";
    let cmd = equivalence_command(SUBJECT, "/srv");
    let got = Harness::with_store(STORE, 1).run(&cmd);

    assert_eq!(
        got.store, STORE,
        "the target's equivalence was replaced: a failed listing must stop the \
         build before the add, not add blind"
    );
    assert_outcome(
        "equivalence/listing failure, writable store",
        &got,
        1,
        "",
        &equivalence_listing_failure_diagnostic(SUBJECT),
        LISTING_CALL,
    );
}

/// The paired positive for R1: the same stub, a listing that reads, and a
/// subject the store does not hold. The add runs and the store gains the row,
/// which is what makes the assertion above an absence the harness can see.
#[test]
fn selinux_equivalence_writes_the_target_store_when_the_listing_reads() {
    let cmd = equivalence_command("/var/srv", "/srv");
    let got = Harness::with_store("", 0).run(&cmd);
    assert_eq!(
        got.store, "/var/srv = /srv\n",
        "the add did not reach the store"
    );
    assert_eq!(got.status, 0);
    assert!(!got.executed, "an operand executed");
}

/// R3's paired positive. The renderer's job is to **not** emit this command,
/// so it cannot be reached through the renderer; § 8.9's negative case has
/// the same problem and solves it the same way, by building the body from
/// the transcribed template and running that.
///
/// With `/var/srv = /srv` in the store, semanage refuses a file context under
/// the subject on both the `-a` and the `-m`. Rule 1 has no `|| true` after
/// the `-m`, so the build ends here. That is what the renderer declines to
/// ship.
#[test]
fn selinux_a_rule_under_an_equivalence_subject_would_end_the_build() {
    const SPEC: &str = "/var/srv/data(/.*)?";
    let body = sel::rule1_rendered(SPEC, "", "-t httpd_sys_content_t");
    let cmd = sel::command_of(&body);
    let got = Harness::with_store("/var/srv = /srv\n", 0).run(&cmd);

    assert_ne!(
        got.status, 0,
        "the command the renderer refuses to emit must end the build"
    );
    assert!(
        got.stderr.contains("conflicts with equivalency rule"),
        "the refusal did not come from the equivalence: {:?}",
        got.stderr
    );
    assert_eq!(
        got.argv,
        argv(
            &[
                LISTING_CALL,
                &["fcontext", "-d", SPEC],
                &["fcontext", "-a", "-t", HTTPD_TYPE, SPEC],
                &["fcontext", "-m", "-t", HTTPD_TYPE, SPEC],
            ]
            .concat()
        ),
        "both the add and the modify must be refused, or the -m fallback would rescue it"
    );
    assert!(!got.executed, "an operand executed");

    // Paired negative, same stub and store: a spec that is not under the
    // subject runs the triple and exits 0, so the refusal above is the
    // equivalence's doing and not the stub refusing everything.
    let sibling = sel::command_of(&sel::rule1_rendered(
        "/var/srvbackup/data(/.*)?",
        "",
        "-t httpd_sys_content_t",
    ));
    let ok = Harness::with_store("/var/srv = /srv\n", 0).run(&sibling);
    assert_eq!(
        ok.status, 0,
        "a sibling path must not be refused: {:?}",
        ok.stderr
    );
}

// ---------------------------------------------------------------------------
// The whole script, as the build runs it
// ---------------------------------------------------------------------------

/// The rules the whole-script cases replay, in snapshot order: a label, an
/// equivalence, a directory label and a label. None is under `/srv`, whose
/// rules add the image's own `/var/srv = /srv` step ahead of them.
const SCRIPT_FIRST: &str = "/data/a(/.*)?";
const SCRIPT_SUBJECT: &str = "/var/web";
const SCRIPT_LABELED_LIKE: &str = "/data/www";
const SCRIPT_THIRD: &str = "/data/b";
const SCRIPT_LAST: &str = "/data/c(/.*)?";

fn script_snapshot() -> InspectionSnapshot {
    sel::snapshot_rules(vec![
        sel::label(SCRIPT_FIRST, FcontextFileType::All, HTTPD_TYPE),
        sel::equivalence(SCRIPT_SUBJECT, SCRIPT_LABELED_LIKE),
        sel::label(SCRIPT_THIRD, FcontextFileType::Directory, HTTPD_TYPE),
        sel::label(SCRIPT_LAST, FcontextFileType::All, HTTPD_TYPE),
    ])
}

/// The calls one rule 1 step makes when nothing stops it: the listing, the
/// tolerated `-d`, and the `-a`.
fn label_calls<'a>(spec: &'a str, file_type: &[&'a str]) -> Vec<&'a str> {
    [
        LISTING_CALL,
        &["fcontext", "-d"],
        file_type,
        &[spec],
        &["fcontext", "-a"],
        file_type,
        &["-t", HTTPD_TYPE, spec],
    ]
    .concat()
}

/// The calls the rule 2 step makes for an equivalence the target lacks.
fn equivalence_calls<'a>(subject: &'a str, labeled_like: &'a str) -> Vec<&'a str> {
    [
        LISTING_CALL,
        &["fcontext", "-a", "-e", labeled_like, subject],
    ]
    .concat()
}

/// Every rule of [`script_snapshot`] runs, in snapshot order, in one
/// process: the steps share the script's strict mode, so this is the
/// success half of the boundary the failure cases below test.
#[test]
fn selinux_full_script_runs_every_rule_in_order() {
    let got = Harness::new("", 0, 0).run_script(&script_snapshot());
    let expected = [
        label_calls(SCRIPT_FIRST, &[]),
        equivalence_calls(SCRIPT_SUBJECT, SCRIPT_LABELED_LIKE),
        label_calls(SCRIPT_THIRD, &["-f", "d"]),
        label_calls(SCRIPT_LAST, &[]),
    ]
    .concat();
    assert_outcome("full script", &got, 0, "", "", &expected);
}

/// A rule whose add fails, by both `-a` and `-m` for a label or `-a -e` for
/// an equivalence, stops the script: it exits nonzero and no later rule
/// makes a call. The executed-step cases above run each step in its own
/// shell, so they cannot see this.
#[test]
fn selinux_full_script_stops_at_the_first_failing_rule() {
    let label_failure: Vec<&str> = [
        label_calls(SCRIPT_FIRST, &[]),
        vec!["fcontext", "-m", "-t", HTTPD_TYPE, SCRIPT_FIRST],
    ]
    .concat();
    let equivalence_failure: Vec<&str> = [
        label_calls(SCRIPT_FIRST, &[]),
        equivalence_calls(SCRIPT_SUBJECT, SCRIPT_LABELED_LIKE),
    ]
    .concat();
    let cases = [
        ("label: -a and -m fail", SCRIPT_FIRST, label_failure),
        (
            "equivalence: -a -e fails",
            SCRIPT_SUBJECT,
            equivalence_failure,
        ),
    ];
    for (case, failing, expected) in cases {
        let got = Harness::failing(failing).run_script(&script_snapshot());
        assert_outcome(case, &got, 1, "", "", &expected);
    }
}

/// A target listing much larger than a pipe buffer, its one matching
/// subject on the first line. The first rule sees the match and is skipped
/// with its diagnostic; the rules after it still run. Under `pipefail` a
/// `grep -q` that exits on that first line fails a pipeline still writing
/// into it, turning the match into a miss, which is why the script reads
/// the subjects from a here-string. The control replays the piped form on
/// the same listing and sees it miss, so the listing is large enough to
/// show the difference.
#[test]
fn selinux_full_script_matches_early_in_a_large_listing() {
    const PADDING_ROWS: usize = 20_000;
    const MATCHED: &str = "/data/matched";
    const AFTER: &str = "/data/after(/.*)?";
    let snap = sel::snapshot_rules(vec![
        sel::label(MATCHED, FcontextFileType::All, HTTPD_TYPE),
        sel::label(AFTER, FcontextFileType::All, HTTPD_TYPE),
        sel::equivalence(SCRIPT_SUBJECT, SCRIPT_LABELED_LIKE),
    ]);
    let mut listing = format!("{MATCHED} = /data\n");
    for row in 0..PADDING_ROWS {
        listing.push_str(&format!("/padding/{row:05} = /data\n"));
    }

    let got = Harness::new(&listing, 0, 0).run_script(&snap);
    let expected = [
        LISTING_CALL.to_vec(),
        label_calls(AFTER, &[]),
        equivalence_calls(SCRIPT_SUBJECT, SCRIPT_LABELED_LIKE),
    ]
    .concat();
    assert_outcome(
        "large listing, early match",
        &got,
        0,
        "",
        &skip_diagnostic(MATCHED),
        &expected,
    );

    // Control: the piped form the here-string replaced, on the same listing.
    const HERE_STRING: &str = r#"grep -qxF -- "$spec" <<<"$subjects""#;
    const PIPED: &str = r#"printf '%s\n' "$subjects" | grep -qxF -- "$spec""#;
    let script = selinux::fcontext_script(&snap).expect("the snapshot has a script");
    assert!(
        script.contains(HERE_STRING),
        "the script no longer reads the subjects from a here-string:\n{script}"
    );
    let piped = Harness::new(&listing, 0, 0).run_script_text(&script.replace(HERE_STRING, PIPED));
    assert!(
        piped
            .argv
            .windows(3)
            .any(|w| w == ["fcontext", "-d", MATCHED]),
        "the piped form matched too, so this listing does not exercise the \
         early exit: {:?}",
        piped.stderr
    );
}
