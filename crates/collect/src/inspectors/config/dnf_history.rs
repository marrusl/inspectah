//! The packages dnf 4 removed, read from its transaction history for the
//! orphan pass, and which package each leftover belongs to.
//!
//! `dnf history list` prints one row per transaction: the numeric ID, the
//! command line, the date, an action summary and a count. It names no
//! package. `dnf history info` with explicit IDs prints one block per
//! transaction, newest first, separated by a rule, and each block's
//! `Packages Altered:` section has one line per package: the action, the
//! NEVRA and the repo. Its `Scriptlet output:` section holds rpm's
//! messages, among them `warning: <path> saved as <path>.rpmsave` for
//! each edited config rpm kept when it erased a package. A range such as
//! `1..last` merges the transactions into one block instead, so the IDs
//! are passed one by one. Both commands read only the history database
//! (measured on RHEL 9.8 with dnf 4.14 and RHEL 10.2 with dnf 4.20,
//! 2026-12-21).
//!
//! So the pass runs the list for the IDs, then one `history info` per
//! [`HISTORY_INFO_BATCH`] IDs, which keeps each command's arguments, run
//! time and output bounded however long the history is. Detecting the
//! subscription-manager plugin ([`LocalDnf::detect`]) may run
//! `dnf --version` first.

use crate::inspectors::rpm::dnf_metadata::LocalDnf;
use inspectah_core::machine_state::rpm_backup_base;
use inspectah_core::traits::executor::{DEFAULT_COMMAND_TIMEOUT, Executor};
use inspectah_core::types::rpm::{CommandFailure, DnfHistoryWarning, HistoryReadFailure};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// The most transaction IDs one `dnf history info` is given. A batch
/// this size prints a few thousand lines for ordinary transactions and
/// tens of thousands when each installs hundreds of packages (a RHEL
/// 10.2 install prints about 470 lines), far inside the executor's 30
/// second budget and its 64 MiB output cap, while a history of 2,000
/// transactions still takes 20 commands.
pub(super) const HISTORY_INFO_BATCH: usize = 100;

/// The header of the section that lists a transaction's packages.
const PACKAGES_ALTERED: &str = "Packages Altered:";

/// The header of the section that holds rpm's messages.
const SCRIPTLET_OUTPUT: &str = "Scriptlet output:";

/// How a block's first line names its transaction.
const TRANSACTION_ID_PREFIX: &str = "Transaction ID :";

/// The marker dnf puts before a package the transaction did not finish.
const NOT_DONE_MARKER: &str = "**";

/// How rpm's message about a config it kept on erasing a package begins.
const RPM_WARNING_PREFIX: &str = "warning: ";

/// What stands between the two paths in that message.
const SAVED_AS: &str = " saved as ";

/// The suffix rpm gives the config it kept on erasing a package.
const RPMSAVE_SUFFIX: &str = ".rpmsave";

/// What may follow a package's name at the start of a file named after
/// it: `rsyslog.conf`, `rsyslog-logrotate`, `named_extra.conf`.
const NAME_SEPARATORS: [char; 3] = ['.', '-', '_'];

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

    /// Whether the action writes a package's files, so rpm may report a
    /// config it kept for it. A removal's message is about the removed
    /// package; a reason change touches no file.
    fn writes_files(self) -> bool {
        !self.removes_package() && self != Self::ReasonChange
    }
}

/// One transaction's block in `dnf history info` output.
#[derive(Debug, Default)]
struct Transaction {
    /// Its ID; 0 for lines before any `Transaction ID :` line.
    id: u32,
    /// The names of the packages it removed or obsoleted.
    removed: Vec<String>,
    /// Whether it also installed, upgraded, downgraded or reinstalled a
    /// package, whose kept configs rpm reports in the same output.
    writes_files: bool,
    /// The `.rpmsave` copies rpm reported keeping.
    saved: Vec<String>,
}

impl Transaction {
    /// The package this transaction removed that rpm kept `path` for. In
    /// a transaction that also wrote packages, none: rpm reports their
    /// kept configs in the same output, and a written package's name can
    /// start with a removed one's (`foo-bar` upgraded beside `foo`
    /// removed). In one that only removed, it is the one package it
    /// removed, or the removed package `path` is named after
    /// ([`named_after`]), or none.
    fn saver(&self, path: &str) -> Option<&str> {
        if self.writes_files {
            return None;
        }
        match self.removed.as_slice() {
            [only] => Some(only),
            removed => named_after(file_name(path), removed.iter().map(String::as_str)),
        }
    }
}

/// What dnf's history says about removed packages, for the orphan pass.
#[derive(Debug, Default)]
pub(super) struct RemovalHistory {
    /// The names of every package a read transaction removed.
    removed: BTreeSet<String>,
    /// Every `.rpmsave` copy rpm reported keeping in a read transaction,
    /// with the package it kept it for ([`Transaction::saver`]), or
    /// `None` when that cannot be told. The latest transaction to report
    /// a path decides it.
    saved: BTreeMap<String, Option<String>>,
    /// Set when a batch failed or was cut short: the read stopped there.
    pub(super) incomplete: Option<DnfHistoryWarning>,
}

impl RemovalHistory {
    /// The names of every package a read transaction removed.
    pub(super) fn removed(&self) -> impl Iterator<Item = &str> {
        self.removed.iter().map(String::as_str)
    }

    /// The removed package the file at `path` is left over from, or
    /// `None` when it is from none: a package installed on the host now
    /// (`installed`) has left nothing over.
    ///
    /// rpm's own message about the path decides first: a `.rpmsave` it
    /// reported keeping is its transaction's ([`Transaction::saver`]),
    /// and nobody's when that transaction cannot tell. Any other path
    /// belongs to the package it is named after ([`named_after`]), of
    /// every package removed or installed.
    pub(super) fn package_for<'a>(
        &'a self,
        path: &str,
        installed: &'a HashSet<String>,
    ) -> Option<&'a str> {
        let name = match self.saved.get(path) {
            Some(saver) => saver.as_deref()?,
            None => named_after(
                file_name(path),
                self.removed().chain(installed.iter().map(String::as_str)),
            )?,
        };
        (!installed.contains(name)).then_some(name)
    }

    /// Adds `transactions`, oldest first.
    fn extend(&mut self, mut transactions: Vec<Transaction>) {
        transactions.sort_by_key(|t| t.id);
        for transaction in &transactions {
            for path in &transaction.saved {
                let saver = transaction.saver(path).map(str::to_owned);
                self.saved.insert(path.clone(), saver);
            }
        }
        self.removed
            .extend(transactions.into_iter().flat_map(|t| t.removed));
    }
}

/// The file name in `path`.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The one of `names` a file called `file_name` is named after: the
/// longest name the file name, less rpm's backup suffixes, equals or
/// starts with followed by `.`, `-` or `_`. `rsyslog-logrotate.conf` is
/// `rsyslog-logrotate`'s where both are named; `rpcbind.rpmsave` is not
/// `bind`'s.
fn named_after<'a>(file_name: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let stem = rpm_backup_base(file_name).unwrap_or(file_name);
    names
        .into_iter()
        .filter(|name| {
            stem.strip_prefix(name)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(NAME_SEPARATORS))
        })
        .max_by_key(|name| name.len())
}

/// dnf's history of removed packages. Empty when the list fails or holds
/// no dnf 4 row; [`RemovalHistory::incomplete`] when a `history info`
/// batch failed.
pub(super) fn read_removal_history(exec: &dyn Executor) -> RemovalHistory {
    read_with(exec, LocalDnf::detect(exec))
}

/// [`read_removal_history`] with `dnf`'s command line.
fn read_with(exec: &dyn Executor, dnf: LocalDnf) -> RemovalHistory {
    let mut history = RemovalHistory::default();
    let list = exec.run("dnf", &dnf.rpmdb_only(&["history", "list", "--reverse"]));
    if list.exit_code != 0 {
        return history;
    }
    let ids = transaction_ids(&list.stdout);
    let mut read = 0;
    for batch in ids.chunks(HISTORY_INFO_BATCH) {
        let batch_ids: Vec<String> = batch.iter().map(u32::to_string).collect();
        let mut args = vec!["history", "info"];
        args.extend(batch_ids.iter().map(String::as_str));
        let info = exec.run("dnf", &dnf.rpmdb_only(&args));
        let failure = CommandFailure::of(&info, DEFAULT_COMMAND_TIMEOUT)
            .map(HistoryReadFailure::from)
            .or(info.truncated().then_some(HistoryReadFailure::Truncated));
        if let Some(failure) = failure {
            history.incomplete = Some(DnfHistoryWarning::DnfHistoryIncomplete {
                read,
                transactions: ids.len(),
                failure,
            });
            break;
        }
        history.extend(parse_transactions(&info.stdout));
        read += batch.len();
    }
    history
}

/// The transaction IDs in `dnf history list` output: the first column of
/// each row whose first field is a number.
fn transaction_ids(list: &str) -> Vec<u32> {
    list.lines()
        .filter_map(|line| line.split_once('|')?.0.trim().parse().ok())
        .collect()
}

/// The section of a transaction's block a line is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    PackagesAltered,
    ScriptletOutput,
    Other,
}

/// The transactions in `dnf history info` output. Only `Packages
/// Altered:` lines name packages: the scriptlet output below them can
/// also start with `Removed`. Only the scriptlet output's `saved as`
/// messages name kept copies.
fn parse_transactions(info: &str) -> Vec<Transaction> {
    let mut transactions = vec![Transaction::default()];
    let mut section = Section::Other;
    for line in info.lines() {
        let current = transactions.last_mut().expect("never empty");
        if !line.starts_with(char::is_whitespace) {
            if let Some(id) = line.strip_prefix(TRANSACTION_ID_PREFIX) {
                transactions.push(Transaction {
                    id: id.trim().parse().unwrap_or_default(),
                    ..Default::default()
                });
            }
            section = match line {
                PACKAGES_ALTERED => Section::PackagesAltered,
                SCRIPTLET_OUTPUT => Section::ScriptletOutput,
                _ => Section::Other,
            };
            continue;
        }
        match section {
            Section::PackagesAltered => read_altered_line(line.trim_start(), current),
            Section::ScriptletOutput => current.saved.extend(saved_copy(line)),
            Section::Other => {}
        }
    }
    transactions
}

/// Records a `Packages Altered:` line in `transaction`.
fn read_altered_line(entry: &str, transaction: &mut Transaction) {
    if entry.starts_with(NOT_DONE_MARKER) {
        return;
    }
    let Some((action, rest)) = PackageAction::split_line(entry) else {
        return;
    };
    if action.writes_files() {
        transaction.writes_files = true;
    }
    if !action.removes_package() {
        return;
    }
    if let Some(name) = rest.split_whitespace().next().and_then(package_name) {
        transaction.removed.push(name.to_string());
    }
}

/// The copy a scriptlet output line says rpm kept, as dnf prints it: a
/// line number, then `warning: <path> saved as <path>.rpmsave`. The
/// second path must be the first with `.rpmsave` added, so a path that
/// holds ` saved as ` is still read whole.
fn saved_copy(line: &str) -> Option<String> {
    let message = line
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start()
        .strip_prefix(RPM_WARNING_PREFIX)?
        .trim_end();
    message.match_indices(SAVED_AS).find_map(|(at, _)| {
        let (original, copy) = (&message[..at], &message[at + SAVED_AS.len()..]);
        (copy.strip_suffix(RPMSAVE_SUFFIX) == Some(original)).then(|| copy.to_string())
    })
}

/// The name in a NEVRA as dnf prints it, `name-[epoch:]version-release.arch`:
/// what is left after the arch and the last two `-` fields.
fn package_name(nevra: &str) -> Option<&str> {
    let (nevr, _arch) = nevra.rsplit_once('.')?;
    let (nev, _release) = nevr.rsplit_once('-')?;
    let (name, _version) = nev.rsplit_once('-')?;
    (!name.is_empty()).then_some(name)
}

/// `dnf history list` output, as dnf 4 prints it, for transactions
/// `ids`, each a removal of one package.
#[cfg(test)]
fn history_list(ids: impl IntoIterator<Item = u32>) -> String {
    let mut list = String::from(
        "ID     | Command line             | Date and time    | Action(s)      | Altered\n\
         -------------------------------------------------------------------------------\n",
    );
    for id in ids {
        list.push_str(&format!(
            "{id:>6} | remove                   | 2026-12-21 13:20 | Removed        |    1   \n"
        ));
    }
    list
}

/// One transaction's block of `dnf history info` output, in dnf 4's
/// layout, removing `names`.
#[cfg(test)]
fn removal_block(id: u32, names: &[&str]) -> String {
    let packages: String = names
        .iter()
        .map(|name| format!("    Removed {name}-1.0-1.el9.noarch @@System\n"))
        .collect();
    format!(
        "Transaction ID : {id}\nReturn-Code    : Success\nCommand Line   : remove\n\
         Packages Altered:\n{packages}"
    )
}

/// `mock` answering both history commands for one transaction that
/// removed `names`, in dnf 4's layout (`tests` holds real output).
#[cfg(test)]
pub(super) fn with_removal_history(
    mock: crate::executor::mock::MockExecutor,
    names: &[&str],
) -> crate::executor::mock::MockExecutor {
    with_history_info(mock, &removal_block(1, names))
}

/// `mock` answering both history commands for transaction 1 with `info`.
#[cfg(test)]
pub(super) fn with_history_info(
    mock: crate::executor::mock::MockExecutor,
    info: &str,
) -> crate::executor::mock::MockExecutor {
    use inspectah_core::traits::executor::ExecResult;
    let ok = |stdout: String| ExecResult {
        stdout,
        ..Default::default()
    };
    mock.with_command("dnf history list --reverse", ok(history_list([1])))
        .with_command("dnf history info 1", ok(info.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::{ExecResult, STDOUT_TRUNCATED_NOTE};
    use std::time::Duration;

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

    /// The names `info` records as removed, sorted, each once.
    fn removed_in(info: &str) -> Vec<String> {
        let mut history = RemovalHistory::default();
        history.extend(parse_transactions(info));
        history.removed().map(str::to_owned).collect()
    }

    fn ok(stdout: impl Into<String>) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            ..Default::default()
        }
    }

    /// The `dnf history info` command for `ids`.
    fn info_command(ids: impl IntoIterator<Item = u32>) -> String {
        let ids: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
        format!("dnf history info {}", ids.join(" "))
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
   2 warning: /etc/curlrc saved as /etc/curlrc.rpmsave
";

    /// A removal beside an upgrade of a package whose name starts with
    /// the removed one's: rpm's message is about the upgraded package's
    /// config, and `foo-bar` is installed now.
    const MIXED_INFO: &str = "\
Transaction ID : 8
Packages Altered:
    Removed  foo-1.0-1.el9.noarch @@System
    Upgrade  foo-bar-2.0-1.el9.noarch @baseos
    Upgraded foo-bar-1.0-1.el9.noarch @@System
Scriptlet output:
   1 warning: /etc/foo-bar.conf saved as /etc/foo-bar.conf.rpmsave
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
            assert_eq!(removed_in(info), *expected, "{case}");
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
            (
                "python3.12-libs-3.12.1-1.el9.x86_64",
                Some("python3.12-libs"),
            ),
            ("no-arch-or-release", None),
            ("-1.0-1.el9.aarch64", None),
            ("", None),
        ];
        for (nevra, expected) in cases {
            assert_eq!(package_name(nevra), expected, "{nevra}");
        }
    }

    /// rpm's `saved as` messages, in the real output and in forms it
    /// does not print.
    #[test]
    fn saved_copies_come_from_rpm_saved_as_messages() {
        let saved = |info: &str| -> Vec<(u32, Vec<String>)> {
            parse_transactions(info)
                .into_iter()
                .filter(|t| !t.saved.is_empty())
                .map(|t| (t.id, t.saved))
                .collect()
        };
        assert_eq!(
            saved(RHEL9_INFO),
            [
                (
                    4,
                    vec![
                        "/etc/chrony.keys.rpmsave".to_string(),
                        "/etc/chrony.conf.rpmsave".to_string()
                    ]
                ),
                (2, vec!["/etc/rsyslog.conf.rpmsave".to_string()]),
            ]
        );
        assert_eq!(
            saved(RHEL10_INFO),
            [
                (5, vec!["/etc/chrony.conf.rpmsave".to_string()]),
                (2, vec!["/etc/rsyslog.conf.rpmsave".to_string()]),
            ]
        );
        let lines = [
            (
                "   3 warning: /etc/a b saved as x.conf saved as /etc/a b saved as x.conf.rpmsave",
                Some("/etc/a b saved as x.conf.rpmsave"),
            ),
            (
                "   1 warning: /etc/app.conf saved as /etc/other.conf.rpmsave",
                None,
            ),
            (
                "   1 warning: /etc/app.conf created as /etc/app.conf.rpmnew",
                None,
            ),
            ("   1 /etc/app.conf saved as /etc/app.conf.rpmsave", None),
        ];
        for (line, expected) in lines {
            assert_eq!(saved_copy(line).as_deref(), expected, "{line}");
        }
    }

    /// The history `package_for` reads `info` as.
    fn history(info: &str) -> RemovalHistory {
        let mut history = RemovalHistory::default();
        history.extend(parse_transactions(info));
        history
    }

    /// Which removed package each leftover belongs to: rpm's own message
    /// first, then the file's name, and never a package installed now.
    #[test]
    fn a_leftover_belongs_to_the_package_rpm_or_its_name_names() {
        let blocks = |blocks: &[String]| blocks.join(BLOCK_RULE);
        let two_removed_one_saved = format!(
            "{}Scriptlet output:\n   1 warning: /etc/named.conf saved as /etc/named.conf.rpmsave\n",
            removal_block(3, &["bind", "bind-libs"])
        );
        let one_removed_one_saved = |id, name: &str, path: &str| {
            format!(
                "{}Scriptlet output:\n   1 warning: {path} saved as {path}.rpmsave\n",
                removal_block(id, &[name])
            )
        };
        let none = HashSet::new();
        let installed =
            |names: &[&str]| -> HashSet<String> { names.iter().map(|n| n.to_string()).collect() };
        /// The case, the history, the packages installed now, the path
        /// and the package it belongs to.
        type Case = (
            &'static str,
            String,
            HashSet<String>,
            &'static str,
            Option<&'static str>,
        );
        let cases: &[Case] = &[
            // A transaction that removed two packages: the name decides.
            (
                "rpm's copy, two removed",
                RHEL9_INFO.into(),
                none.clone(),
                "/etc/rsyslog.conf.rpmsave",
                Some("rsyslog"),
            ),
            (
                "rpm's copy, one removed",
                RHEL9_INFO.into(),
                none.clone(),
                "/etc/chrony.keys.rpmsave",
                Some("chrony"),
            ),
            // Overlapping names: the longest the file is named after.
            (
                "overlapping names",
                RHEL9_INFO.into(),
                none.clone(),
                "/etc/rsyslog-logrotate.conf.rpmsave",
                Some("rsyslog-logrotate"),
            ),
            (
                "a name later in the file name",
                RHEL9_INFO.into(),
                none.clone(),
                "/etc/custom.rsyslog.rpmsave",
                None,
            ),
            (
                "stacked suffixes",
                RHEL9_INFO.into(),
                none.clone(),
                "/etc/rsyslog-logrotate.rpmnew.rpmsave",
                Some("rsyslog-logrotate"),
            ),
            // A directory named after a package does not name its files.
            (
                "directory leftover",
                RHEL9_INFO.into(),
                none.clone(),
                "/etc/rsyslog.d/custom.conf.rpmsave",
                None,
            ),
            // A name inside another word is not the file's name.
            (
                "unrelated substring",
                removal_block(1, &["bind"]),
                none.clone(),
                "/etc/rpcbind.rpmsave",
                None,
            ),
            (
                "unrelated suffix",
                removal_block(1, &["bind"]),
                none.clone(),
                "/etc/bindery.conf.rpmsave",
                None,
            ),
            (
                "name with separator",
                removal_block(1, &["bind"]),
                none.clone(),
                "/etc/bind_extra.conf.rpmsave",
                Some("bind"),
            ),
            // rpm's message wins over the name rule.
            (
                "rpm names one package",
                one_removed_one_saved(1, "bind", "/etc/named.conf"),
                none.clone(),
                "/etc/named.conf.rpmsave",
                Some("bind"),
            ),
            (
                "rpm's message over the name",
                blocks(&[
                    removal_block(2, &["rsyslog"]),
                    one_removed_one_saved(7, "logwatch", "/etc/rsyslog-extra.conf"),
                ]),
                none.clone(),
                "/etc/rsyslog-extra.conf.rpmsave",
                Some("logwatch"),
            ),
            // rpm's message, but not which of two packages: nobody's,
            // even with a package of that name removed elsewhere.
            (
                "rpm cannot tell",
                blocks(&[removal_block(1, &["named"]), two_removed_one_saved.clone()]),
                none.clone(),
                "/etc/named.conf.rpmsave",
                None,
            ),
            // A transaction that also wrote packages: the copy may be
            // theirs, so it is nobody's, even where a removed package's
            // name starts the file's.
            (
                "upgrade beside a removal",
                OTHER_ACTIONS_INFO.into(),
                none.clone(),
                "/etc/curlrc.rpmsave",
                None,
            ),
            (
                "upgrade of a longer name beside a removal",
                MIXED_INFO.into(),
                installed(&["foo-bar"]),
                "/etc/foo-bar.conf.rpmsave",
                None,
            ),
            // The latest transaction to report a path decides it.
            (
                "the latest report",
                blocks(&[
                    one_removed_one_saved(9, "logwatch", "/etc/x.conf"),
                    one_removed_one_saved(2, "rsyslog", "/etc/x.conf"),
                ]),
                none.clone(),
                "/etc/x.conf.rpmsave",
                Some("logwatch"),
            ),
            // A package installed now left nothing over, by rpm's message
            // or by name, and its name still beats a shorter removed one.
            (
                "reinstalled, rpm's copy",
                RHEL9_INFO.into(),
                installed(&["chrony"]),
                "/etc/chrony.conf.rpmsave",
                None,
            ),
            (
                "reinstalled, by name",
                RHEL9_INFO.into(),
                installed(&["rsyslog-logrotate"]),
                "/etc/rsyslog-logrotate.conf.rpmsave",
                None,
            ),
            (
                "installed, never removed",
                RHEL9_INFO.into(),
                installed(&["rsyslog-gnutls"]),
                "/etc/rsyslog-gnutls.conf.rpmsave",
                None,
            ),
            (
                "another package installed",
                RHEL9_INFO.into(),
                installed(&["rsyslog-gnutls"]),
                "/etc/rsyslog.conf.rpmsave",
                Some("rsyslog"),
            ),
        ];
        for (case, info, installed, path, expected) in cases {
            assert_eq!(
                history(info).package_for(path, installed),
                *expected,
                "{case}"
            );
        }
    }

    /// The two commands, as the scan runs them on a dnf 4 host without
    /// the subscription-manager plugin, for a history of one batch.
    #[test]
    fn removed_packages_reads_the_list_then_one_info_for_every_id() {
        let exec = MockExecutor::new()
            .with_command("dnf history list --reverse", ok(RHEL10_LIST))
            .with_command("dnf history info 1 2 3 4 5", ok(RHEL10_INFO));
        let history = read_removal_history(&exec);
        assert_eq!(
            history.removed().collect::<Vec<_>>(),
            ["chrony", "libfastjson", "rsyslog"]
        );
        assert_eq!(history.incomplete, None);
        let commands: Vec<String> = exec
            .command_log()
            .into_iter()
            .filter(|c| c.contains("history"))
            .collect();
        assert_eq!(
            commands,
            ["dnf history list --reverse", "dnf history info 1 2 3 4 5"]
        );
    }

    /// A history one transaction longer than a batch takes two `history
    /// info` calls, the subscription-manager flag on each, and a batch
    /// that fails, times out or is cut short stops the read with a
    /// warning naming how much was read. The removals read before it are
    /// kept; a cut-short batch's are not, as its last line may be cut.
    #[test]
    fn history_info_runs_in_batches_and_a_failed_batch_is_a_warning() {
        let last = u32::try_from(HISTORY_INFO_BATCH).expect("a small batch") + 1;
        let first_batch = 1..last;
        let list = history_list(1..=last);
        let first_info = format!("{}{BLOCK_RULE}", removal_block(1, &["first"]));
        let second_info = removal_block(last, &["second"]);
        let failed = ExecResult {
            exit_code: 1,
            ..Default::default()
        };
        let truncated = ok(format!("{first_info}{STDOUT_TRUNCATED_NOTE}"));
        let incomplete = |read, failure| {
            Some(DnfHistoryWarning::DnfHistoryIncomplete {
                read,
                transactions: HISTORY_INFO_BATCH + 1,
                failure,
            })
        };
        /// The case, the first batch's answer, the second's when it is
        /// asked, what is removed and the warning.
        type Case = (
            &'static str,
            ExecResult,
            Option<ExecResult>,
            &'static [&'static str],
            Option<DnfHistoryWarning>,
        );
        let cases: Vec<Case> = vec![
            (
                "both batches",
                ok(&*first_info),
                Some(ok(&*second_info)),
                &["first", "second"],
                None,
            ),
            (
                "the second fails",
                ok(&*first_info),
                Some(failed.clone()),
                &["first"],
                incomplete(
                    HISTORY_INFO_BATCH,
                    HistoryReadFailure::Exited { exit_code: 1 },
                ),
            ),
            (
                "the first is cut short",
                truncated,
                None,
                &[],
                incomplete(0, HistoryReadFailure::Truncated),
            ),
        ];
        for (case, first, second, removed, warning) in cases {
            let mut exec = MockExecutor::new()
                .with_command(&format!("dnf {DISABLE} history list --reverse"), ok(&*list))
                .with_command(
                    &info_command(first_batch.clone()).replacen(
                        "dnf ",
                        &format!("dnf {DISABLE} "),
                        1,
                    ),
                    first,
                );
            if let Some(second) = second {
                exec = exec.with_command(&format!("dnf {DISABLE} history info {last}"), second);
            }
            let history = read_with(&exec, LocalDnf::with_subscription_plugin());
            assert_eq!(history.removed().collect::<Vec<_>>(), removed, "{case}");
            assert_eq!(history.incomplete, warning, "{case}");
            let commands = exec.command_log();
            assert!(
                commands
                    .iter()
                    .all(|c| c.starts_with(&format!("dnf {DISABLE} "))),
                "{case}: {commands:?}"
            );
        }
        let calls = |exec: &MockExecutor| exec.command_log().len();
        let exec = MockExecutor::new()
            .with_command(&format!("dnf {DISABLE} history list --reverse"), ok(&*list))
            .with_command(
                &info_command(first_batch.clone()).replacen("dnf ", &format!("dnf {DISABLE} "), 1),
                ok(&*first_info),
            )
            .with_command(
                &format!("dnf {DISABLE} history info {last}"),
                ok(&*second_info),
            );
        read_with(&exec, LocalDnf::with_subscription_plugin());
        assert_eq!(calls(&exec), 3, "the list and two batches");
    }

    /// A batch the executor kills after its budget stops the read.
    #[test]
    fn a_timed_out_batch_is_a_warning() {
        let exec = MockExecutor::new()
            .with_command("dnf history list --reverse", ok(RHEL9_LIST))
            .with_slow_command(
                "dnf history info 1 2 3 4 5",
                DEFAULT_COMMAND_TIMEOUT + Duration::from_secs(1),
                ok(RHEL9_INFO),
            );
        let history = read_removal_history(&exec);
        assert_eq!(history.removed().count(), 0);
        assert_eq!(
            history.incomplete,
            Some(DnfHistoryWarning::DnfHistoryIncomplete {
                read: 0,
                transactions: 5,
                failure: HistoryReadFailure::TimedOut {
                    seconds: DEFAULT_COMMAND_TIMEOUT.as_secs()
                },
            })
        );
    }

    /// The flag that keeps the subscription-manager plugin from loading.
    const DISABLE: &str = crate::inspectors::rpm::dnf_metadata::DISABLE_SUBSCRIPTION_MANAGER;

    #[test]
    fn a_failed_command_or_an_empty_history_finds_nothing() {
        let failed = ExecResult {
            exit_code: 1,
            ..Default::default()
        };
        let hosts = [
            (
                "list fails",
                MockExecutor::new().with_command("dnf history list --reverse", failed.clone()),
                None,
            ),
            (
                "info fails",
                MockExecutor::new()
                    .with_command("dnf history list --reverse", ok(RHEL9_LIST))
                    .with_command("dnf history info 1 2 3 4 5", failed),
                Some(DnfHistoryWarning::DnfHistoryIncomplete {
                    read: 0,
                    transactions: 5,
                    failure: HistoryReadFailure::Exited { exit_code: 1 },
                }),
            ),
            (
                "no transactions",
                MockExecutor::new()
                    .with_command("dnf history list --reverse", ExecResult::default()),
                None,
            ),
        ];
        for (case, exec, warning) in hosts {
            let history = read_removal_history(&exec);
            assert_eq!(history.removed().count(), 0, "{case}");
            assert_eq!(history.incomplete, warning, "{case}");
        }
    }
}
