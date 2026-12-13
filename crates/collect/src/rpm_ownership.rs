use inspectah_core::traits::executor::Executor;
use std::collections::HashSet;

/// `rpm --queryformat` template that emits exactly one owned path per
/// line and nothing else.
///
/// `--dump` was used here previously. It also puts the path first, but
/// follows it with space-separated trailing fields, and it quotes
/// nothing: a path containing a space is indistinguishable from a path
/// followed by fields. Stock packages ship such paths (firmware blobs
/// named after hardware, for one), so every one of them fell out of the
/// owned set and the /usr walk reported it as unmanaged. Parsing from
/// the right does not rescue it either, because the trailing symlink
/// target field can itself contain spaces.
///
/// Each path is preceded by its numeric file state and one space
/// (`0 /usr/bin/bash`). The state is a decimal number with no space in
/// it, so the line splits at its first space and the rest of the line is
/// the path, spaces and all. The `fstate` formatter is not used: two of
/// its names, `not installed` and `net shared`, contain a space.
///
/// The argv is passed to `Command` unshelled, so the `\n` here is the
/// two-character escape `rpm` expands, not a literal newline.
pub(crate) const OWNED_PATHS_QUERY_FORMAT: &str = "[%{FILESTATES} %{FILENAMES}\\n]";

/// `RPMFILE_STATE_NORMAL`, as `%{FILESTATES}` prints it: the package
/// installed the file.
const FILE_STATE_NORMAL: &str = "0";

/// `RPMFILE_STATE_NETSHARED`, as `%{FILESTATES}` prints it: the file is
/// on a `%_netshared_path` another host installs, and counts as installed.
const FILE_STATE_NETSHARED: &str = "3";

/// What `%{FILESTATES}` prints for a package that lists files but has no
/// state array. `rpm -qf` matches such a file (see [`counts_as_installed`]).
const FILE_STATE_ABSENT: &str = "(none)";

/// Whether a file in `state` is owned as `rpm -qf` decides it.
///
/// `rpm -qf` looks a path up with `RPMDBI_INSTFILENAMES`, which keeps a
/// file only when `RPMFILE_IS_INSTALLED` holds: state normal or net
/// shared (upstream `lib/rpmdb.c`, `rpmdbFindByFile`, identical in RPM
/// 4.16 and 4.19).
///
/// A package with no state array prints `(none)` and counts as installed
/// too. `rpmdbFindByFile` ignores a failed `FILESTATES` fetch and tests
/// the reset container, whose `rpmtdGetNumber` is 0, state normal.
///
/// Every other state is left out:
///
/// - not installed (2): excluded at install time by `--excludepath`,
///   `--excludedocs`, `%_install_langs` or a `%_netshared_path` the host
///   does not share. The package lists the path but never wrote it, so a
///   file someone later put there is theirs.
/// - replaced (1): another package's copy took the path, and that
///   package lists it as normal if it is still installed.
/// - wrong color (4): the other architecture's copy of a multilib file,
///   which that package lists as normal.
fn counts_as_installed(state: &str) -> bool {
    state == FILE_STATE_NORMAL || state == FILE_STATE_NETSHARED || state == FILE_STATE_ABSENT
}

/// Legacy top-level prefixes that usrmerge turned into symlinks into
/// `/usr` (`/lib -> usr/lib` and so on).
///
/// Packages built before or without usrmerge still record these paths in
/// the rpmdb (`kernel-core` records `/lib/modules/...`, libgcc records
/// `/lib64/...`), while a walk over `/usr` sees the merged path. Without
/// the `/usr` form in the owned set the walk reports the kernel module
/// tree and libgcc as unmanaged content.
pub(crate) const USRMERGE_LEGACY_PREFIXES: &[&str] = &["/lib/", "/lib64/", "/bin/", "/sbin/"];

/// Build the set of all file paths owned by any installed RPM package.
///
/// Queries every installed package for its file list, one path per
/// line with its file state, and keeps only the paths `rpm -qf` would
/// match ([`counts_as_installed`]). The returned set contains normalized
/// absolute paths (no
/// trailing slashes, no double slashes). A path recorded under a
/// `USRMERGE_LEGACY_PREFIXES` prefix is inserted both as recorded and
/// with `/usr` prepended, so ownership matches on a usrmerged host and
/// is unchanged on one that is not.
///
/// This is intentionally separate from `RpmState.owned_paths` (which
/// is filtered to `/etc` for config deduplication). The /usr walk
/// needs the full unfiltered set to diff against.
///
/// Reused by Task 3 (extended /etc walk).
///
/// `None` when the `rpm` query fails, so "ownership is unknown" stays
/// apart from "no file is owned": a caller that read a failed query as an
/// empty set would report every file it walks as unowned.
///
/// `None` too when the query succeeds but no path counts as owned. An
/// installed RPM system owns at least the `filesystem` package's tree, so
/// an empty set means the database is unusable, not that nothing is
/// packaged. `rpm` exits 0 with no output when its database is
/// missing: it creates a fresh empty one and lists no packages.
pub fn try_build_rpm_owned_set(exec: &dyn Executor) -> Option<HashSet<String>> {
    let result = exec.run(
        "rpm",
        &["--query", "--all", "--qf", OWNED_PATHS_QUERY_FORMAT],
    );
    if result.exit_code != 0 {
        return None;
    }
    let mut owned = HashSet::new();
    for line in result.stdout.lines() {
        // Everything after the state's one space is the path. Do not
        // split further and do not trim: both would corrupt paths that
        // legally contain spaces.
        let Some((state, path)) = line.split_once(' ') else {
            continue;
        };
        if !counts_as_installed(state) {
            continue;
        }
        let normalized = normalize_path(path);
        if normalized.is_empty() {
            continue;
        }
        if USRMERGE_LEGACY_PREFIXES
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
        {
            owned.insert(format!("/usr{normalized}"));
        }
        owned.insert(normalized);
    }
    if owned.is_empty() {
        return None;
    }
    Some(owned)
}

fn normalize_path(path: &str) -> String {
    path.trim_end_matches('/').replace("//", "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;

    /// The `MockExecutor` key is `cmd + " " + args.join(" ")`, and a
    /// mismatch silently yields exit 127 rather than a failure the test
    /// can see. Build it from the same constant the collector uses.
    fn owned_set_command_key() -> String {
        format!("rpm --query --all --qf {}", OWNED_PATHS_QUERY_FORMAT)
    }

    fn mock_owned_set(stdout: &str) -> MockExecutor {
        MockExecutor::new().with_command(
            &owned_set_command_key(),
            ExecResult {
                stdout: stdout.to_string(),
                exit_code: 0,
                ..Default::default()
            },
        )
    }

    #[test]
    fn test_build_rpm_owned_set_parses_one_path_per_line() {
        let output = "0 /usr/bin/bash\n0 /usr/lib64/libc.so.6\n0 /etc/passwd\n";
        let exec = mock_owned_set(output);

        let owned = try_build_rpm_owned_set(&exec).expect("the rpm query succeeds");
        assert!(owned.contains("/usr/bin/bash"));
        assert!(owned.contains("/usr/lib64/libc.so.6"));
        assert!(owned.contains("/etc/passwd"));
        assert_eq!(owned.len(), 3);
    }

    /// Regression: stock packages own paths containing spaces, and they
    /// must land in the owned set intact or the /usr walk reports them
    /// as unmanaged content the user is asked to act on.
    ///
    /// This path is real. `brcmfmac-firmware` owns it on RHEL 10, where
    /// it and 32 siblings were reported as actionable unmanaged /usr
    /// entries. Under the previous `--dump` parsing the line read:
    ///
    /// ```text
    /// /usr/lib/firmware/brcm/brcmfmac43241b4-sdio.Intel Corp.-VALLEYVIEW C0 PLATFORM.txt.xz 968 1769731200 fc6bc7e9860d2344e6ea45c6fff2e4eef9c14fe28107fad841f28d99b9cc66ee 0100644 root root 0 0 0 X
    /// ```
    ///
    /// and the first whitespace-delimited field truncated it at
    /// `...-sdio.Intel`.
    #[test]
    fn test_build_rpm_owned_set_keeps_paths_containing_spaces() {
        let firmware_path =
            "/usr/lib/firmware/brcm/brcmfmac43241b4-sdio.Intel Corp.-VALLEYVIEW C0 PLATFORM.txt.xz";
        let output = format!("0 /usr/bin/bash\n0 {}\n", firmware_path);
        let exec = mock_owned_set(&output);

        let owned = try_build_rpm_owned_set(&exec).expect("the rpm query succeeds");
        assert!(
            owned.contains(firmware_path),
            "owned set lost the space-containing path; got {:?}",
            owned
        );
        assert!(
            !owned.contains("/usr/lib/firmware/brcm/brcmfmac43241b4-sdio.Intel"),
            "owned set contains a truncated path; got {:?}",
            owned
        );
        assert_eq!(owned.len(), 2);
    }

    /// Regression: on a usrmerged host the rpmdb records `/lib/...` for
    /// packages such as kernel-core while the /usr walk sees
    /// `/usr/lib/...`. Both forms must be owned, for every legacy prefix.
    #[test]
    fn test_build_rpm_owned_set_adds_usr_form_of_legacy_paths() {
        let cases = [
            ("/lib/modules/x/y.ko", "/usr/lib/modules/x/y.ko"),
            ("/lib64/libgcc_s.so.1", "/usr/lib64/libgcc_s.so.1"),
            ("/bin/legacy-tool", "/usr/bin/legacy-tool"),
            ("/sbin/legacy-daemon", "/usr/sbin/legacy-daemon"),
        ];
        assert_eq!(cases.len(), USRMERGE_LEGACY_PREFIXES.len());
        for (recorded, merged) in cases {
            let exec = mock_owned_set(&format!("0 {recorded}\n"));
            let owned = try_build_rpm_owned_set(&exec).expect("the rpm query succeeds");
            assert!(owned.contains(recorded), "lost {recorded}: {owned:?}");
            assert!(owned.contains(merged), "missing {merged}: {owned:?}");
            assert_eq!(owned.len(), 2, "{owned:?}");
        }
    }

    /// Only the legacy directories themselves are mapped. A path that
    /// merely shares a prefix string, or is already under /usr, or lives
    /// elsewhere, is inserted once and not rewritten.
    #[test]
    fn test_build_rpm_owned_set_leaves_other_paths_alone() {
        let output =
            "0 /usr/lib/modules/x/y.ko\n0 /library/file\n0 /binaries/tool\n0 /etc/passwd\n";
        let exec = mock_owned_set(output);
        let owned = try_build_rpm_owned_set(&exec).expect("the rpm query succeeds");
        let mut got: Vec<&str> = owned.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            vec![
                "/binaries/tool",
                "/etc/passwd",
                "/library/file",
                "/usr/lib/modules/x/y.ko",
            ]
        );
    }

    /// Regression: `%{FILENAMES}` alone lists every path a package
    /// declares, the ones it never installed included, while `rpm -qf`
    /// matches only a file in state normal or net shared. A path excluded
    /// at install time and later created by hand is the user's, and must
    /// not read as owned.
    #[test]
    fn test_build_rpm_owned_set_keeps_only_installed_file_states() {
        let cases = [
            ("0", true),      // normal
            ("1", false),     // replaced
            ("2", false),     // not installed
            ("3", true),      // net shared
            ("4", false),     // wrong color
            ("(none)", true), // no state array: read as normal
        ];
        for (state, owned) in cases {
            let exec = mock_owned_set(&format!(
                "0 /usr/bin/bash\n{state} /opt/acme/etc/app.conf\n"
            ));
            let set = try_build_rpm_owned_set(&exec).expect("the rpm query succeeds");
            assert!(set.contains("/usr/bin/bash"), "state {state}: {set:?}");
            assert_eq!(
                set.contains("/opt/acme/etc/app.conf"),
                owned,
                "state {state}: {set:?}"
            );
        }
    }

    /// A path with spaces after a state prefix stays whole, and a line
    /// with no state is skipped rather than read as a path.
    #[test]
    fn test_build_rpm_owned_set_splits_only_at_the_state() {
        let exec = mock_owned_set("2 /opt/a b/c d\n0 /opt/x y/z\n/opt/stateless\n");
        let set = try_build_rpm_owned_set(&exec).expect("the rpm query succeeds");
        let mut got: Vec<&str> = set.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(got, vec!["/opt/x y/z"]);
    }

    #[test]
    fn test_build_rpm_owned_set_returns_none_on_failure() {
        let exec = MockExecutor::new().with_command(
            &owned_set_command_key(),
            ExecResult {
                exit_code: 1,
                stderr: "rpm: not found".to_string(),
                ..Default::default()
            },
        );

        assert!(try_build_rpm_owned_set(&exec).is_none());
    }

    /// Regression: with its database missing, `rpm` creates an empty one
    /// and exits 0 with no output. A successful query that leaves nothing
    /// owned is unknown ownership, not "nothing is owned", or every walk
    /// reports every file it reaches. Seen on a real RHEL 10 host with the
    /// rpmdb moved aside.
    #[test]
    fn test_build_rpm_owned_set_returns_none_when_nothing_is_owned() {
        for stdout in [
            "",
            "2 /opt/acme/excluded
1 /usr/bin/replaced
",
        ] {
            let exec = mock_owned_set(stdout);
            assert!(
                try_build_rpm_owned_set(&exec).is_none(),
                "stdout {stdout:?}"
            );
        }
    }

    #[test]
    fn test_normalize_path_strips_trailing_slash() {
        assert_eq!(normalize_path("/usr/bin/"), "/usr/bin");
    }

    #[test]
    fn test_normalize_path_collapses_double_slashes() {
        assert_eq!(normalize_path("/usr//lib64//foo"), "/usr/lib64/foo");
    }

    #[test]
    fn test_normalize_path_noop_for_clean_path() {
        assert_eq!(normalize_path("/usr/bin/bash"), "/usr/bin/bash");
    }
}
