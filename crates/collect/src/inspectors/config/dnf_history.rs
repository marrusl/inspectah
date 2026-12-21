//! The packages dnf 4 removed, read from its transaction history for the
//! orphan pass.
//!
//! `dnf history list` prints one row per transaction: the numeric ID, the
//! command line, the date, an action summary and a count. It names no
//! package. `dnf history info` with explicit IDs prints one block per
//! transaction, newest first, separated by a rule, and each block's
//! `Packages Altered:` section has one line per package: the action, the
//! NEVRA and the repo. A range such as `1..last` merges the transactions
//! into one block instead, so the IDs are passed one by one. Both
//! commands read only the history database (measured on RHEL 9.8 with
//! dnf 4.14 and RHEL 10.2 with dnf 4.20, 2026-12-21).
//!
//! So the pass runs two commands whatever the length of the history: the
//! list for the IDs, then one `history info` with all of them.

use crate::inspectors::rpm::dnf_metadata::LocalDnf;
use inspectah_core::traits::executor::Executor;
use std::collections::BTreeSet;

/// The header of the section that lists a transaction's packages.
const PACKAGES_ALTERED: &str = "Packages Altered:";

/// The marker dnf puts before a package the transaction did not finish.
const NOT_DONE_MARKER: &str = "**";

/// What a transaction did to one package: libdnf's action names, as
/// `dnf history info` prints them on a `Packages Altered:` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PackageAction {
    Install,
    Upgrade,
    Upgraded,
    Downgrade,
    Downgraded,
    Reinstall,
    Reinstalled,
    Obsolete,
    Obsoleted,
    Removed,
    ReasonChange,
}

impl PackageAction {
    /// Every action with the name dnf prints for it.
    const NAMES: [(&'static str, Self); 11] = [
        ("Install", Self::Install),
        ("Upgrade", Self::Upgrade),
        ("Upgraded", Self::Upgraded),
        ("Downgrade", Self::Downgrade),
        ("Downgraded", Self::Downgraded),
        ("Reinstall", Self::Reinstall),
        ("Reinstalled", Self::Reinstalled),
        ("Obsolete", Self::Obsolete),
        ("Obsoleted", Self::Obsoleted),
        ("Removed", Self::Removed),
        ("Reason Change", Self::ReasonChange),
    ];

    /// The action a `Packages Altered:` line starts with, and the rest of
    /// the line. The name must be followed by whitespace, so `Upgraded`
    /// is not read as `Upgrade`.
    fn split_line(line: &str) -> Option<(Self, &str)> {
        Self::NAMES.iter().find_map(|&(name, action)| {
            let rest = line.strip_prefix(name)?;
            rest.starts_with(char::is_whitespace)
                .then_some((action, rest))
        })
    }

    /// Whether the package is gone from the host after the action. An
    /// upgraded, downgraded or reinstalled package's old version is
    /// replaced by the new one, so only a removal and an obsoleted
    /// package leave the host without the package.
    fn removes_package(self) -> bool {
        match self {
            Self::Removed | Self::Obsoleted => true,
            Self::Install
            | Self::Upgrade
            | Self::Upgraded
            | Self::Downgrade
            | Self::Downgraded
            | Self::Reinstall
            | Self::Reinstalled
            | Self::Obsolete
            | Self::ReasonChange => false,
        }
    }
}

/// The names of the packages dnf's history records as removed, sorted.
/// Empty when either command fails or the list holds no dnf 4 row.
pub(super) fn removed_packages(exec: &dyn Executor) -> Vec<String> {
    let dnf = LocalDnf::detect(exec);
    let list = exec.run("dnf", &dnf.rpmdb_only(&["history", "list", "--reverse"]));
    if list.exit_code != 0 {
        return Vec::new();
    }
    let ids = transaction_ids(&list.stdout);
    if ids.is_empty() {
        return Vec::new();
    }
    let ids: Vec<String> = ids.iter().map(u32::to_string).collect();
    let mut args = vec!["history", "info"];
    args.extend(ids.iter().map(String::as_str));
    let info = exec.run("dnf", &dnf.rpmdb_only(&args));
    if info.exit_code != 0 {
        return Vec::new();
    }
    parse_removed_packages(&info.stdout).into_iter().collect()
}

/// The transaction IDs in `dnf history list` output: the first column of
/// each row whose first field is a number.
fn transaction_ids(list: &str) -> Vec<u32> {
    list.lines()
        .filter_map(|line| line.split_once('|')?.0.trim().parse().ok())
        .collect()
}

/// The names of the packages `dnf history info` output records as
/// removed. Only `Packages Altered:` lines are read: the scriptlet output
/// below them can also start with `Removed`.
fn parse_removed_packages(info: &str) -> BTreeSet<String> {
    let mut removed = BTreeSet::new();
    let mut in_altered = false;
    for line in info.lines() {
        if !line.starts_with(char::is_whitespace) {
            in_altered = line == PACKAGES_ALTERED;
            continue;
        }
        if !in_altered {
            continue;
        }
        let entry = line.trim_start();
        if entry.starts_with(NOT_DONE_MARKER) {
            continue;
        }
        let Some((action, rest)) = PackageAction::split_line(entry) else {
            continue;
        };
        if !action.removes_package() {
            continue;
        }
        if let Some(name) = rest.split_whitespace().next().and_then(package_name) {
            removed.insert(name.to_string());
        }
    }
    removed
}

/// The name in a NEVRA as dnf prints it, `name-[epoch:]version-release.arch`:
/// what is left after the arch and the last two `-` fields.
fn package_name(nevra: &str) -> Option<&str> {
    let (nevr, _arch) = nevra.rsplit_once('.')?;
    let (nev, _release) = nevr.rsplit_once('-')?;
    let (name, _version) = nev.rsplit_once('-')?;
    (!name.is_empty()).then_some(name)
}

/// `mock` answering both history commands for one transaction that
/// removed `names`, in dnf 4's layout (`tests` holds real output).
#[cfg(test)]
pub(super) fn with_removal_history(
    mock: crate::executor::mock::MockExecutor,
    names: &[&str],
) -> crate::executor::mock::MockExecutor {
    use inspectah_core::traits::executor::ExecResult;
    let list = format!(
        "ID     | Command line             | Date and time    | Action(s)      | Altered\n\
         -------------------------------------------------------------------------------\n\
         \x20    1 | remove                   | 2026-12-21 13:20 | Removed        | {:>4}   \n",
        names.len()
    );
    let packages: String = names
        .iter()
        .map(|name| format!("    Removed {name}-1.0-1.el9.noarch @@System\n"))
        .collect();
    let info = format!(
        "Transaction ID : 1\nReturn-Code    : Success\nCommand Line   : remove\n\
         Packages Altered:\n{packages}"
    );
    let ok = |stdout: String| ExecResult {
        stdout,
        ..Default::default()
    };
    mock.with_command("dnf history list --reverse", ok(list))
        .with_command("dnf history info 1", ok(info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;

    const RHEL9_LIST: &str =
        include_str!("../../../../../testdata/fixtures/config/dnf-history/rhel9/history-list.txt");
    const RHEL9_INFO: &str =
        include_str!("../../../../../testdata/fixtures/config/dnf-history/rhel9/history-info.txt");
    const RHEL9_CLEAN_LIST: &str = include_str!(
        "../../../../../testdata/fixtures/config/dnf-history/rhel9/clean-history-list.txt"
    );
    const RHEL10_LIST: &str =
        include_str!("../../../../../testdata/fixtures/config/dnf-history/rhel10/history-list.txt");
    const RHEL10_INFO: &str =
        include_str!("../../../../../testdata/fixtures/config/dnf-history/rhel10/history-info.txt");
    const RHEL10_CLEAN_LIST: &str = include_str!(
        "../../../../../testdata/fixtures/config/dnf-history/rhel10/clean-history-list.txt"
    );

    /// The rule dnf prints between two transactions' blocks.
    const BLOCK_RULE: &str =
        "-------------------------------------------------------------------------------\n";

    /// The block of one transaction in multi-ID `dnf history info` output,
    /// what `dnf history info <id>` prints for it alone.
    fn block(info: &str, id: u32) -> &str {
        let header = format!("Transaction ID : {id}\n");
        info.split(BLOCK_RULE)
            .find(|block| block.starts_with(&header))
            .expect("the fixture holds the transaction")
    }

    /// Hand-written in dnf 4's layout, because the test guests could not
    /// reach their repos to upgrade, downgrade or reinstall anything. The
    /// action names are libdnf's.
    const OTHER_ACTIONS_INFO: &str = "\
Transaction ID : 7
Return-Code    : Success
Command Line   : upgrade
Packages Altered:
    Upgrade     curl-8.12.1-2.el10.aarch64      @rhel-10-for-aarch64-baseos-rpms
    Upgraded    curl-8.12.1-1.el10.aarch64      @@System
    Downgrade   tzdata-2025a-1.el10.noarch      @rhel-10-for-aarch64-baseos-rpms
    Downgraded  tzdata-2025b-1.el10.noarch      @@System
    Reinstall   bash-5.2.26-6.el10.aarch64      @rhel-10-for-aarch64-baseos-rpms
    Reinstalled bash-5.2.26-6.el10.aarch64      @@System
    Obsolete    newname-1:2.0-1.el10.aarch64    @rhel-10-for-aarch64-appstream-rpms
    Obsoleted   oldname-1:1.9-3.el10.aarch64    @@System
 ** Removed     unfinished-1.0-1.el10.aarch64   @@System
    Reason Change libestr-0.1.11-11.el10.aarch64 @rhel-10-for-aarch64-appstream-rpms
Scriptlet output:
   1 Removed '/etc/systemd/system/multi-user.target.wants/oldname.service'.
";

    /// Lines dnf does not print, or prints elsewhere in the block.
    const MALFORMED_INFO: &str = "\
Packages Altered:
    Removed
    Removed     no-arch-or-release
    Removed     .aarch64
    Removedx    looks-alike-1.0-1.el9.aarch64   @@System
    Erasing     erase-1.0-1.el9.aarch64         @@System
    garbage line
Removed     outside-1.0-1.el9.aarch64           @@System
Scriptlet output:
    Removed     scriptlet-1.0-1.el9.aarch64     @@System
";

    #[test]
    fn transaction_ids_are_the_numeric_first_column() {
        let cases: &[(&str, &str, &[u32])] = &[
            ("rhel9", RHEL9_LIST, &[1, 2, 3, 4, 5]),
            ("rhel10", RHEL10_LIST, &[1, 2, 3, 4, 5]),
            ("rhel9 clean", RHEL9_CLEAN_LIST, &[1]),
            ("rhel10 clean", RHEL10_CLEAN_LIST, &[1]),
            ("no history", "", &[]),
            (
                "header only",
                "ID | Command line | Date and time | Action(s) | Altered\n",
                &[],
            ),
            ("malformed", "12 no separator\n x | 3 | y\n-1 | z\n", &[]),
        ];
        for (case, list, expected) in cases {
            assert_eq!(transaction_ids(list), *expected, "{case}");
        }
    }

    #[test]
    fn removed_packages_come_from_packages_altered_removals() {
        let cases: &[(&str, &str, &[&str])] = &[
            // rsyslog with its leftover config, a dependency it took with
            // it, chrony, and libfastjson alone in an autoremove. libestr
            // had only its reason changed.
            (
                "rhel9",
                RHEL9_INFO,
                &["chrony", "libfastjson", "rsyslog", "rsyslog-logrotate"],
            ),
            ("rhel10", RHEL10_INFO, &["chrony", "libfastjson", "rsyslog"]),
            (
                "rhel9 autoremove only",
                block(RHEL9_INFO, 5),
                &["libfastjson"],
            ),
            (
                "rhel10 autoremove only",
                block(RHEL10_INFO, 4),
                &["libfastjson"],
            ),
            // The clean snapshot's one transaction, the install.
            ("rhel9 clean", block(RHEL9_INFO, 1), &[]),
            ("rhel10 clean", block(RHEL10_INFO, 1), &[]),
            ("reason change only", block(RHEL9_INFO, 3), &[]),
            (
                "upgrade, downgrade, reinstall",
                OTHER_ACTIONS_INFO,
                &["oldname"],
            ),
            ("malformed", MALFORMED_INFO, &[]),
            ("empty", "", &[]),
        ];
        for (case, info, expected) in cases {
            let removed: Vec<String> = parse_removed_packages(info).into_iter().collect();
            assert_eq!(removed, *expected, "{case}");
        }
    }

    #[test]
    fn package_name_drops_epoch_version_release_and_arch() {
        let cases = [
            ("rsyslog-8.2510.0-2.el9_8.2.aarch64", Some("rsyslog")),
            (
                "rsyslog-logrotate-8.2510.0-2.el9_8.2.aarch64",
                Some("rsyslog-logrotate"),
            ),
            (
                "fonts-filesystem-1:2.0.5-7.el9.1.noarch",
                Some("fonts-filesystem"),
            ),
            ("no-arch-or-release", None),
            ("-1.0-1.el9.aarch64", None),
            ("", None),
        ];
        for (nevra, expected) in cases {
            assert_eq!(package_name(nevra), expected, "{nevra}");
        }
    }

    /// The two commands, as the scan runs them on a dnf 4 host without
    /// the subscription-manager plugin.
    #[test]
    fn removed_packages_reads_the_list_then_one_info_for_every_id() {
        let exec = MockExecutor::new()
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    stdout: RHEL10_LIST.into(),
                    ..Default::default()
                },
            )
            .with_command(
                "dnf history info 1 2 3 4 5",
                ExecResult {
                    stdout: RHEL10_INFO.into(),
                    ..Default::default()
                },
            );
        assert_eq!(
            removed_packages(&exec),
            ["chrony", "libfastjson", "rsyslog"]
        );
        let history: Vec<String> = exec
            .command_log()
            .into_iter()
            .filter(|c| c.contains("history"))
            .collect();
        assert_eq!(
            history,
            ["dnf history list --reverse", "dnf history info 1 2 3 4 5"]
        );
    }

    #[test]
    fn a_failed_command_or_an_empty_history_finds_nothing() {
        let failed = ExecResult {
            exit_code: 1,
            ..Default::default()
        };
        let listed = ExecResult {
            stdout: RHEL9_LIST.into(),
            ..Default::default()
        };
        let hosts = [
            (
                "list fails",
                MockExecutor::new().with_command("dnf history list --reverse", failed.clone()),
            ),
            (
                "info fails",
                MockExecutor::new()
                    .with_command("dnf history list --reverse", listed)
                    .with_command("dnf history info 1 2 3 4 5", failed),
            ),
            (
                "no transactions",
                MockExecutor::new()
                    .with_command("dnf history list --reverse", ExecResult::default()),
            ),
        ];
        for (case, exec) in hosts {
            assert!(removed_packages(&exec).is_empty(), "{case}");
        }
    }
}
