//! Detects POSIX ACLs and file capabilities on the carried roots (spec
//! § 4.6). Neither is carried yet; the scan records where they are so the
//! notice can tell the operator. One command per root, never per file,
//! and only the paths are kept: an ACL entry can name a directory user.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use inspectah_core::ownership_recorder::CARRIED_ROOTS;
use inspectah_core::traits::executor::{ExecResult, Executor};
use inspectah_core::types::ownership::{ACL_TOOL, CAPABILITY_TOOL, Detection, DetectionGap};

/// The exit status a command that cannot be started gives.
const NOT_INSTALLED_EXIT: i32 = 127;

/// The line `getfacl` opens each file's block with.
const GETFACL_FILE_PREFIX: &str = "# file: ";

/// The gap reason for a `getcap` line no single path can be read from.
const AMBIGUOUS_GETCAP_LINE: &str =
    "getcap printed a line whose path could not be told from its capabilities";

/// The operators of a capability clause (`cap_to_text(3)`).
const CAPABILITY_OPERATORS: [char; 3] = ['=', '+', '-'];

/// What may follow a clause's names: its operators and the flags they
/// set (effective, inheritable, permitted).
const CAPABILITY_ACTION_BYTES: &[u8] = b"=+-eip";

/// Paths under the carried roots with an ACL beyond the mode bits.
pub fn detect_acls(exec: &dyn Executor) -> Detection {
    detect(exec, Tool::Getfacl)
}

/// Paths under the carried roots with a file capability.
pub fn detect_capabilities(exec: &dyn Executor) -> Detection {
    detect(exec, Tool::Getcap)
}

/// A detection command: what it is called with on one root, and how its
/// output names a path.
#[derive(Debug, Clone, Copy)]
enum Tool {
    Getfacl,
    Getcap,
}

/// The paths one run printed, and whether any line named none clearly.
#[derive(Default)]
struct Parsed {
    paths: BTreeSet<String>,
    ambiguous: bool,
}

impl Tool {
    fn command(self) -> &'static str {
        match self {
            Tool::Getfacl => ACL_TOOL,
            Tool::Getcap => CAPABILITY_TOOL,
        }
    }

    fn args(self, root: &str) -> Vec<&str> {
        match self {
            Tool::Getfacl => vec!["-R", "--skip-base", "--absolute-names", root],
            Tool::Getcap => vec!["-r", root],
        }
    }

    fn parse(self, exec: &dyn Executor, stdout: &str) -> Parsed {
        let mut parsed = Parsed::default();
        for line in stdout.lines() {
            match self {
                Tool::Getfacl => {
                    if let Some(name) = line.strip_prefix(GETFACL_FILE_PREFIX) {
                        parsed.paths.insert(unescape_getfacl(name));
                    }
                }
                Tool::Getcap if line.trim().is_empty() => {}
                Tool::Getcap => match getcap_path(exec, line) {
                    Some(path) => {
                        parsed.paths.insert(path.to_string());
                    }
                    None => parsed.ambiguous = true,
                },
            }
        }
        parsed
    }
}

/// Run `tool` once on each carried root. Only a root the host reports
/// absent (`NotFound`) is skipped, since it holds nothing to carry; a
/// root whose metadata fails otherwise is still checked. A run that
/// fails, writes to stderr, or prints a line no path can be read from is
/// a gap for that root, and keeps the paths it did print.
fn detect(exec: &dyn Executor, tool: Tool) -> Detection {
    let mut paths = BTreeSet::new();
    let mut gaps = Vec::new();
    for root in CARRIED_ROOTS {
        if matches!(exec.symlink_metadata(Path::new(root)), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            continue;
        }
        let result = exec.run(tool.command(), &tool.args(root));
        let parsed = tool.parse(exec, &result.stdout);
        paths.extend(parsed.paths);
        let reasons: Vec<String> = failure_reason(tool, &result)
            .into_iter()
            .chain(parsed.ambiguous.then(|| AMBIGUOUS_GETCAP_LINE.to_string()))
            .collect();
        if !reasons.is_empty() {
            gaps.push(DetectionGap {
                root: root.to_string(),
                reason: reasons.join("; "),
                host: None,
            });
        }
    }
    Detection { paths, gaps }
}

/// Why a run did not complete, if it did not: the tool is not installed,
/// it exited non-zero, or it reported an error on stderr while exiting
/// zero (getcap does so for a file it cannot read). Names the exit status
/// where non-zero and the first line of stderr.
fn failure_reason(tool: Tool, result: &ExecResult) -> Option<String> {
    let command = tool.command();
    if result.exit_code == NOT_INSTALLED_EXIT {
        return Some(DetectionGap::not_installed_reason(command));
    }
    let first = result
        .stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    match (result.success(), first) {
        (true, None) => None,
        (true, Some(line)) => Some(format!("{command} reported: {line}")),
        (false, Some(line)) => Some(format!("{command} exited {}: {line}", result.exit_code)),
        (false, None) => Some(format!("{command} exited {}", result.exit_code)),
    }
}

/// Undo `getfacl`'s escapes: it writes a space, tab, newline, carriage
/// return or backslash in a name as `\` and three octal digits.
fn unescape_getfacl(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|digits| bytes[i] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)));
        match octal {
            Some(digits) => {
                let value = digits
                    .iter()
                    .fold(0u32, |acc, d| acc * 8 + u32::from(d - b'0'));
                // Three octal digits reach 0o777; getfacl writes only
                // byte values, so anything wider is kept as written.
                match u8::try_from(value) {
                    Ok(byte) => out.push(byte),
                    Err(_) => out.extend_from_slice(&bytes[i..i + 4]),
                }
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The path on one `getcap` line, or `None` when no single path can be
/// read from it. libcap 2.48 and later print `<path> <caps>`; earlier
/// releases print `<path> = <caps>`. getcap does not escape the path, so
/// the line is read from the right: every split where all the words
/// after a space are capability clauses (`cap_to_text(3)`) is a
/// candidate. One candidate is the path; among several (a name whose
/// last words read as clauses, or the older format's ` = `), the one
/// candidate the host has is the path, and otherwise the line is
/// ambiguous.
fn getcap_path<'a>(exec: &dyn Executor, line: &'a str) -> Option<&'a str> {
    let mut candidates = Vec::new();
    let mut rest = line;
    while let Some(space) = rest.rfind(' ') {
        let (path, caps) = (&rest[..space], &line[space + 1..]);
        if !caps.split(' ').all(is_capability_clause) {
            break;
        }
        // `=` alone is a valid capability text: an explicitly empty set,
        // which getcap lists apart from a file with no attribute.
        if !path.is_empty() {
            candidates.push(path);
        }
        rest = path;
    }
    match candidates.as_slice() {
        [only] => Some(only),
        _ => {
            let mut present = candidates
                .into_iter()
                .filter(|path| exec.symlink_metadata(Path::new(path)).is_ok());
            match (present.next(), present.next()) {
                (Some(path), None) => Some(path),
                _ => None,
            }
        }
    }
}

/// Whether `word` is one capability clause: an optional comma list of
/// capability names (`cap_*`, `all` or a number), then one or more
/// operators, each followed by any of the flags `e`, `i`, `p`.
fn is_capability_clause(word: &str) -> bool {
    let Some(at) = word.find(CAPABILITY_OPERATORS) else {
        return false;
    };
    let (names, actions) = word.split_at(at);
    let names_valid = names.is_empty()
        || names.split(',').all(|name| {
            name == "all"
                || (!name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()))
                || name.strip_prefix("cap_").is_some_and(|rest| {
                    !rest.is_empty()
                        && rest
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                })
        });
    names_valid
        && actions
            .bytes()
            .all(|b| CAPABILITY_ACTION_BYTES.contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::types::ownership::DetectionGap;

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    fn failed(code: i32, stdout: &str, stderr: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code: code,
        }
    }

    /// A host where every carried root exists.
    fn host() -> MockExecutor {
        MockExecutor::new()
            .with_dir("/etc", vec![])
            .with_dir("/opt", vec![])
            .with_dir("/usr/local", vec![])
    }

    fn gap(root: &str, reason: &str) -> DetectionGap {
        DetectionGap {
            root: root.into(),
            reason: reason.into(),
            host: None,
        }
    }

    fn paths(found: &[&str]) -> std::collections::BTreeSet<String> {
        found.iter().map(|p| (*p).to_string()).collect()
    }

    /// T31, scan half: an absent tool gives a gap for every root and no
    /// paths; a command that fails on one root keeps the other roots'
    /// paths and gives one gap.
    #[test]
    fn t31_detection() {
        let exec = host()
            .with_command(
                "getcap -r /etc",
                ok("/etc/app/helper cap_net_bind_service=ep\n"),
            )
            .with_command(
                "getcap -r /opt",
                failed(1, "", "getcap: /opt: Input/output error\n"),
            )
            .with_command("getcap -r /usr/local", ok(""));

        let acl = detect_acls(&exec);
        assert_eq!(acl.paths, paths(&[]));
        assert_eq!(
            acl.gaps,
            vec![
                gap("/etc", "getfacl is not installed"),
                gap("/opt", "getfacl is not installed"),
                gap("/usr/local", "getfacl is not installed"),
            ]
        );

        let caps = detect_capabilities(&exec);
        assert_eq!(caps.paths, paths(&["/etc/app/helper"]));
        assert_eq!(
            caps.gaps,
            vec![gap(
                "/opt",
                "getcap exited 1: getcap: /opt: Input/output error"
            )]
        );
    }

    /// One command per root, with exactly the spec's arguments.
    #[test]
    fn one_command_per_root() {
        let exec = host();
        detect_acls(&exec);
        detect_capabilities(&exec);
        assert_eq!(
            exec.command_log(),
            vec![
                "getfacl -R --skip-base --absolute-names /etc",
                "getfacl -R --skip-base --absolute-names /opt",
                "getfacl -R --skip-base --absolute-names /usr/local",
                "getcap -r /etc",
                "getcap -r /opt",
                "getcap -r /usr/local",
            ]
        );
    }

    /// A root the host does not have holds nothing to carry: no command
    /// runs on it and it is no gap.
    #[test]
    fn an_absent_root_is_skipped() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec![])
            .with_dir("/usr/local", vec![])
            .with_command_prefix("getfacl ", ok(""));
        let acl = detect_acls(&exec);
        assert_eq!(acl, Detection::default());
        assert!(!exec.command_log().iter().any(|c| c.ends_with(" /opt")));
    }

    /// `getfacl` output: only the `# file:` lines are read, never the
    /// entries, and its octal escapes are undone.
    #[test]
    fn getfacl_output_gives_paths_only() {
        let exec = host()
            .with_command(
                "getfacl -R --skip-base --absolute-names /etc",
                ok(include_str!(
                    "../../../testdata/fixtures/ownership/detect/getfacl-etc.txt"
                )),
            )
            .with_command_prefix("getfacl ", ok(""));
        let acl = detect_acls(&exec);
        assert_eq!(
            acl.paths,
            paths(&["/etc/app", "/etc/app/my file.conf", "/etc/app/back\\slash"])
        );
        assert!(acl.gaps.is_empty(), "{:?}", acl.gaps);
    }

    /// Both `getcap` formats: `path caps` (libcap 2.48 and later) and
    /// `path = caps` (earlier), the all-capabilities `=ep`, the
    /// explicitly empty set `=`, several
    /// clauses, and a space in the path. Where more than one split reads
    /// as path and capabilities, the one whose path the host has wins.
    #[test]
    fn getcap_output_formats() {
        let cases: [(&str, &[&str]); 6] = [
            (
                "/usr/local/bin/ping cap_net_raw=ep\n",
                &["/usr/local/bin/ping"],
            ),
            (
                "/usr/local/bin/ping = cap_net_raw+ep\n",
                &["/usr/local/bin/ping"],
            ),
            ("/usr/local/bin/all =ep\n", &["/usr/local/bin/all"]),
            ("/usr/local/bin/helper =\n", &["/usr/local/bin/helper"]),
            (
                "/usr/local/my tool cap_net_admin,cap_net_raw=ep cap_sys_time+i\n",
                &["/usr/local/my tool"],
            ),
            (
                "\n/usr/local/a cap_chown=ep\n/usr/local/b cap_kill=ep\n",
                &["/usr/local/a", "/usr/local/b"],
            ),
        ];
        for (stdout, expected) in cases {
            let exec = host()
                .with_file("/usr/local/bin/ping", "")
                .with_file("/usr/local/my tool", "")
                .with_command("getcap -r /usr/local", ok(stdout))
                .with_command_prefix("getcap ", ok(""));
            let caps = detect_capabilities(&exec);
            assert_eq!(caps.paths, paths(expected), "{stdout:?}");
            assert!(caps.gaps.is_empty(), "{stdout:?}: {:?}", caps.gaps);
        }
    }

    /// ` cap_` and ` =` inside a directory or file name stay part of the
    /// path: the capability text is read from the right and validated.
    #[test]
    fn getcap_separators_inside_names_keep_the_whole_path() {
        let cases = [
            (
                "/usr/local/app cap_notes/bin/helper cap_net_raw=ep",
                "/usr/local/app cap_notes/bin/helper",
            ),
            (
                "/usr/local/app =notes/bin/helper cap_net_raw=ep",
                "/usr/local/app =notes/bin/helper",
            ),
            (
                "/usr/local/bin/helper cap_notes cap_net_raw=ep",
                "/usr/local/bin/helper cap_notes",
            ),
            (
                "/usr/local/bin/helper =notes cap_net_raw=ep",
                "/usr/local/bin/helper =notes",
            ),
        ];
        for (line, expected) in cases {
            let exec = host()
                .with_command("getcap -r /usr/local", ok(&format!("{line}\n")))
                .with_command_prefix("getcap ", ok(""));
            let caps = detect_capabilities(&exec);
            assert_eq!(caps.paths, paths(&[expected]), "{line:?}");
            assert!(caps.gaps.is_empty(), "{line:?}: {:?}", caps.gaps);
        }
    }

    /// A line whose path end cannot be told from its capabilities, or
    /// that holds no capability text at all, is a gap for its root; the
    /// root's other lines are kept. When exactly one candidate path
    /// exists on the host, it is the path.
    #[test]
    fn an_ambiguous_getcap_line_is_a_gap() {
        const AMBIGUOUS: &str = "/usr/local/bin/tool =ep cap_kill=ep";
        let reason = "getcap printed a line whose path could not be told from its capabilities";
        let stdout = format!("{AMBIGUOUS}\n/usr/local/bin/ok cap_chown=ep\nnot a getcap line\n");
        let exec = host()
            .with_command("getcap -r /usr/local", ok(&stdout))
            .with_command_prefix("getcap ", ok(""));
        let caps = detect_capabilities(&exec);
        assert_eq!(caps.paths, paths(&["/usr/local/bin/ok"]));
        assert_eq!(caps.gaps, vec![gap("/usr/local", reason)]);

        let resolved = host()
            .with_file("/usr/local/bin/tool =ep", "")
            .with_command("getcap -r /usr/local", ok(&format!("{AMBIGUOUS}\n")))
            .with_command_prefix("getcap ", ok(""));
        let caps = detect_capabilities(&resolved);
        assert_eq!(caps.paths, paths(&["/usr/local/bin/tool =ep"]));
        assert!(caps.gaps.is_empty(), "{:?}", caps.gaps);
    }

    /// getcap reports a file it cannot read on stderr and still exits
    /// zero: the root is a gap, and the paths it printed are kept.
    /// getfacl is held to the same rule.
    #[test]
    fn an_error_on_stderr_with_exit_zero_is_a_gap() {
        let exec = host()
            .with_command(
                "getcap -r /opt",
                failed(
                    0,
                    "/opt/app/bin/probe cap_net_raw=ep\n",
                    "Failed to get capabilities of file '/opt/app/bin/locked' (Permission denied)\n",
                ),
            )
            .with_command_prefix("getcap ", ok(""))
            .with_command(
                "getfacl -R --skip-base --absolute-names /etc",
                failed(0, "", "getfacl: /etc/app/x: Permission denied\n"),
            )
            .with_command_prefix("getfacl ", ok(""));
        let caps = detect_capabilities(&exec);
        assert_eq!(caps.paths, paths(&["/opt/app/bin/probe"]));
        assert_eq!(
            caps.gaps,
            vec![gap(
                "/opt",
                "getcap reported: Failed to get capabilities of file \
                 '/opt/app/bin/locked' (Permission denied)"
            )]
        );
        let acl = detect_acls(&exec);
        assert_eq!(
            acl.gaps,
            vec![gap(
                "/etc",
                "getfacl reported: getfacl: /etc/app/x: Permission denied"
            )]
        );
    }

    /// A root whose metadata cannot be read for any reason but its
    /// absence is still checked, and the failing commands make it a gap
    /// for both tools. `/opt` is not listed as a directory here: like
    /// `Path::exists` on a real host, an existence test reads it as
    /// absent, which is the case that must not skip it.
    #[test]
    fn an_inaccessible_root_is_a_gap_for_both_tools() {
        let denied = failed(1, "", "/opt: Permission denied\n");
        let exec = MockExecutor::new()
            .with_dir("/etc", vec![])
            .with_dir("/usr/local", vec![])
            .with_metadata_error("/opt", std::io::ErrorKind::PermissionDenied)
            .with_command(
                "getfacl -R --skip-base --absolute-names /opt",
                denied.clone(),
            )
            .with_command("getcap -r /opt", denied)
            .with_command_prefix("getfacl ", ok(""))
            .with_command_prefix("getcap ", ok(""));
        assert_eq!(
            detect_acls(&exec).gaps,
            vec![gap("/opt", "getfacl exited 1: /opt: Permission denied")]
        );
        assert_eq!(
            detect_capabilities(&exec).gaps,
            vec![gap("/opt", "getcap exited 1: /opt: Permission denied")]
        );
    }

    /// A command that fails part way keeps the paths it printed and still
    /// names the root as a gap: the result there is incomplete.
    #[test]
    fn a_partial_run_keeps_its_paths_and_is_a_gap() {
        let exec = host()
            .with_command(
                "getfacl -R --skip-base --absolute-names /opt",
                failed(
                    1,
                    "# file: /opt/app/data\n# owner: root\n# group: root\nuser::rwx\n\n",
                    "getfacl: /opt/app/secret: Permission denied\n\
                     getfacl: /opt/app/other: Permission denied\n",
                ),
            )
            .with_command_prefix("getfacl ", ok(""));
        let acl = detect_acls(&exec);
        assert_eq!(acl.paths, paths(&["/opt/app/data"]));
        assert_eq!(
            acl.gaps,
            vec![gap(
                "/opt",
                "getfacl exited 1: getfacl: /opt/app/secret: Permission denied"
            )]
        );
    }
}
