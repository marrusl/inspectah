//! Detects POSIX ACLs and file capabilities on the carried roots (spec
//! § 4.6). Neither is carried yet; the scan records where they are so the
//! notice can tell the operator. One command per root, never per file,
//! and only the paths are kept: an ACL entry can name a directory user.

use std::collections::BTreeSet;
use std::path::Path;

use inspectah_core::ownership_recorder::CARRIED_ROOTS;
use inspectah_core::traits::executor::{ExecResult, Executor};
use inspectah_core::types::ownership::{Detection, DetectionGap};

/// The exit status a command that cannot be started gives.
const NOT_INSTALLED_EXIT: i32 = 127;

/// The line `getfacl` opens each file's block with.
const GETFACL_FILE_PREFIX: &str = "# file: ";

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

impl Tool {
    fn command(self) -> &'static str {
        match self {
            Tool::Getfacl => "getfacl",
            Tool::Getcap => "getcap",
        }
    }

    fn args(self, root: &str) -> Vec<&str> {
        match self {
            Tool::Getfacl => vec!["-R", "--skip-base", "--absolute-names", root],
            Tool::Getcap => vec!["-r", root],
        }
    }

    fn paths(self, stdout: &str) -> impl Iterator<Item = String> + '_ {
        stdout.lines().filter_map(move |line| match self {
            Tool::Getfacl => line.strip_prefix(GETFACL_FILE_PREFIX).map(unescape_getfacl),
            Tool::Getcap => getcap_path(line).map(str::to_string),
        })
    }
}

/// Run `tool` once on each carried root the host has. A root with no
/// such directory holds nothing to carry and is skipped. A failed run
/// keeps whatever paths it printed and is a gap for that root.
fn detect(exec: &dyn Executor, tool: Tool) -> Detection {
    let mut paths = BTreeSet::new();
    let mut gaps = Vec::new();
    for root in CARRIED_ROOTS {
        if !exec.file_exists(Path::new(root)) {
            continue;
        }
        let result = exec.run(tool.command(), &tool.args(root));
        paths.extend(tool.paths(&result.stdout));
        if !result.success() {
            gaps.push(DetectionGap {
                root: root.to_string(),
                reason: failure_reason(tool, &result),
                host: None,
            });
        }
    }
    Detection { paths, gaps }
}

/// Why a run failed: the tool is not installed, or its exit status and
/// the first line it wrote to stderr.
fn failure_reason(tool: Tool, result: &ExecResult) -> String {
    let command = tool.command();
    if result.exit_code == NOT_INSTALLED_EXIT {
        return format!("{command} is not installed");
    }
    let first = result
        .stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    match first {
        Some(line) => format!("{command} exited {}: {line}", result.exit_code),
        None => format!("{command} exited {}", result.exit_code),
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

/// The path on one `getcap` line. libcap 2.48 and later print
/// `<path> <caps>`; earlier releases print `<path> = <caps>`. The
/// capability text starts with `cap_` or `=` (all capabilities), so the
/// path ends at the first space before either. A path that itself holds
/// ` cap_` or ` =` is cut short; such names are not expected on a carried
/// root, and the notice still points at the right directory.
fn getcap_path(line: &str) -> Option<&str> {
    let end = [" =", " cap_"]
        .into_iter()
        .filter_map(|separator| line.find(separator))
        .min()?;
    Some(&line[..end]).filter(|path| !path.is_empty())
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
    /// `path = caps` (earlier), including the all-capabilities `=ep` and
    /// a space in the path.
    #[test]
    fn getcap_output_formats() {
        let cases: [(&str, &[&str]); 5] = [
            (
                "/usr/local/bin/ping cap_net_raw=ep\n",
                &["/usr/local/bin/ping"],
            ),
            (
                "/usr/local/bin/ping = cap_net_raw+ep\n",
                &["/usr/local/bin/ping"],
            ),
            ("/usr/local/bin/all =ep\n", &["/usr/local/bin/all"]),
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
                .with_command("getcap -r /usr/local", ok(stdout))
                .with_command_prefix("getcap ", ok(""));
            let caps = detect_capabilities(&exec);
            assert_eq!(caps.paths, paths(expected), "{stdout:?}");
            assert!(caps.gaps.is_empty(), "{stdout:?}");
        }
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
