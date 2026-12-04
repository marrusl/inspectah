//! The dnf queries that read repository metadata, the one refresh that
//! feeds them, and the rpmdb queries that keep off the network.
//!
//! `dnf group list`, `dnf group info`, `dnf repolist` and
//! `dnf repoquery --available` need the host's repository metadata. With
//! a cold or expired cache, the first of them rebuilds it, which took 48
//! to 56 s on RHEL 9.8 (dnf 4.14 also indexes filelists) and 21 to 25 s
//! on RHEL 10.2: past, or close to, the executor's default budget. So the
//! rpm collector runs [`refresh`] once, with its own budget, and every
//! metadata query after it runs cache-only ([`CACHE_ONLY`]), so each one
//! answers in seconds from the same metadata. These calls keep every
//! plugin, so the repos they read are the ones dnf would use: the
//! subscription-manager plugin regenerates `redhat.repo` and, with
//! `disable_system_repos=1`, disables the other repos.
//!
//! When [`refresh`] does not finish, the metadata queries are not run
//! ([`Refresh::DidNotFinish`], which the collector records on
//! `RpmSection::metadata_refresh` for the repo-less pass after it), and
//! what they answer is unknown, with a warning: on a registered host that cannot reach
//! its subscription server, each would wait out its own budget in the
//! subscription-manager plugin, which contacts the server before dnf
//! reads anything, and a host that cannot reach its repositories has no
//! fresh metadata to give.
//!
//! The queries that read only the rpmdb (`repoquery --installed`,
//! `--userinstalled`, `--requires --resolve --recursive --installed`,
//! `history list`) load no repository at all (dnf 4.14 and 4.20 set
//! `available_repos` only when `--installed` and `--userinstalled` are
//! absent), so they need no plugin either: on a dnf 4 host with the
//! subscription-manager plugin they run with it disabled
//! ([`LocalDnf::rpmdb_only`]), and answer offline.

use inspectah_core::traits::executor::{DEFAULT_COMMAND_TIMEOUT, ExecResult, Executor};
use inspectah_core::types::repo::LookupFailure;
use inspectah_core::types::rpm::{
    CommandFailure, DnfMetadataQuery, DnfMetadataWarning, QueryFailure,
};
use inspectah_core::types::warnings::Warning;
use std::path::Path;
use std::time::Duration;

/// The budget for `dnf makecache`. A cold refresh took 54 to 67 s on
/// RHEL 9.8 and 21 to 30 s on RHEL 10.2, so this leaves about twice the
/// slowest measured time. It is also the most an offline scan waits on
/// dnf: a cold refresh slower than this, from a slow mirror, loses the
/// metadata queries' answers, with a warning.
pub const DNF_MAKECACHE_TIMEOUT: Duration = Duration::from_secs(120);

/// dnf's cache-only option: answer from the cache [`refresh`] built, and
/// never refresh metadata mid-scan.
pub const CACHE_ONLY: &str = "-C";

/// The directory holding each python3 library directory: dnf 4's plugin
/// path is `<python3 purelib>/dnf-plugins`, which is
/// `/usr/lib/python3.9/site-packages/dnf-plugins` on RHEL 9 and
/// `/usr/lib/python3.12/site-packages/dnf-plugins` on RHEL 10.
pub const PYTHON_LIB_PARENT: &str = "/usr/lib";

/// The name prefix of a python3 library directory under
/// [`PYTHON_LIB_PARENT`] (`python3.9`, `python3.12`).
pub const PYTHON3_LIB_PREFIX: &str = "python3.";

/// The subscription-manager dnf 4 plugin module, relative to a python3
/// library directory: `subscription-manager.py`, with a hyphen, as
/// `dnf-plugin-subscription-manager` installs it on RHEL 9 and 10. dnf 4
/// loads every module in its plugin path, with or without the plugin's
/// configuration file, so this file says the plugin is installed. The
/// configuration is not read: where it turns the plugin off, disabling it
/// again costs nothing.
pub const SUBSCRIPTION_MANAGER_PLUGIN_MODULE: &str =
    "site-packages/dnf-plugins/subscription-manager.py";

/// Disables the subscription-manager plugin for one dnf 4 call. The
/// plugin regenerates `redhat.repo` from its server when dnf loads it,
/// which no rpmdb query reads.
pub const DISABLE_SUBSCRIPTION_MANAGER: &str = "--disableplugin=subscription-manager";

/// How to run dnf on this host so an rpmdb query never reaches the
/// network.
///
/// Only the subscription-manager plugin is disabled, and only for rpmdb
/// queries: the other plugins a RHEL host carries (product-id, the
/// dnf-plugins-core commands) reach no server in a query, and the
/// metadata queries keep every plugin so their repo selection is dnf's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalDnf {
    /// The subscription-manager plugin's module is installed on this
    /// dnf 4 host. Off on dnf5, which has no `--disableplugin` option and
    /// no such plugin, so those hosts' command lines stay as they were.
    subscription_manager: bool,
}

impl LocalDnf {
    /// Read the host: the plugin module's directory, and `dnf --version`
    /// (which dnf 4 answers before it loads any plugin) only where the
    /// module is installed.
    pub fn detect(exec: &dyn Executor) -> Self {
        let subscription_manager = subscription_manager_module_installed(exec)
            && super::dnf_vars::detect_flavor(exec) == super::dnf_vars::DnfFlavor::Dnf4;
        Self {
            subscription_manager,
        }
    }

    /// A dnf 4 host that loads the subscription-manager plugin.
    #[cfg(test)]
    pub fn with_subscription_plugin() -> Self {
        Self {
            subscription_manager: true,
        }
    }

    /// The dnf arguments for a query that reads only the rpmdb: `args`,
    /// after the option that keeps the subscription-manager plugin from
    /// loading, where it is installed.
    pub fn rpmdb_only<'a>(self, args: &[&'a str]) -> Vec<&'a str> {
        let flags: &[&str] = if self.subscription_manager {
            &[DISABLE_SUBSCRIPTION_MANAGER]
        } else {
            &[]
        };
        flags.iter().chain(args).copied().collect()
    }
}

/// Whether the subscription-manager plugin module is in a python3
/// library directory under [`PYTHON_LIB_PARENT`].
fn subscription_manager_module_installed(exec: &dyn Executor) -> bool {
    let Ok(entries) = exec.read_dir(Path::new(PYTHON_LIB_PARENT)) else {
        return false;
    };
    entries
        .iter()
        .filter(|name| name.starts_with(PYTHON3_LIB_PREFIX))
        .any(|name| {
            exec.file_exists(
                &Path::new(PYTHON_LIB_PARENT)
                    .join(name)
                    .join(SUBSCRIPTION_MANAGER_PLUGIN_MODULE),
            )
        })
}

/// Whether the metadata cache was refreshed, so the metadata queries can
/// run ([`MetadataRefresh`]).
pub use inspectah_core::types::rpm::MetadataRefresh as Refresh;

/// Run `dnf -C dnf_args` (through `env` with `env` set, when it is not
/// empty), a cache-only metadata query, with the default budget, when
/// the refresh finished. `Err` carries the warning for a query that
/// failed or was not run.
pub fn query(
    refresh: Refresh,
    exec: &dyn Executor,
    query: DnfMetadataQuery,
    env: &[&str],
    dnf_args: &[&str],
) -> Result<ExecResult, Warning> {
    if refresh == Refresh::DidNotFinish {
        return Err(query_warning(query, QueryFailure::RefreshDidNotFinish));
    }
    let dnf: Vec<&str> = [CACHE_ONLY]
        .into_iter()
        .chain(dnf_args.iter().copied())
        .collect();
    let result = if env.is_empty() {
        exec.run("dnf", &dnf)
    } else {
        let args: Vec<&str> = env.iter().copied().chain(["dnf"]).chain(dnf).collect();
        exec.run("env", &args)
    };
    match CommandFailure::of(&result, DEFAULT_COMMAND_TIMEOUT) {
        None => Ok(result),
        Some(failure) => Err(query_warning(query, failure.into())),
    }
}

fn query_warning(query: DnfMetadataQuery, failure: QueryFailure) -> Warning {
    DnfMetadataWarning::DnfQueryFailed { query, failure }.into_warning()
}

/// Run `dnf makecache` once, with [`DNF_MAKECACHE_TIMEOUT`] and every
/// plugin: not `--timer`, which skips on battery or a metered link. Run
/// it before the repo files are captured, so the captured `redhat.repo`
/// is the one the subscription-manager plugin regenerates. When it fails
/// or times out, the metadata queries are skipped
/// ([`Refresh::DidNotFinish`]) and the warning says so.
pub fn refresh(exec: &dyn Executor) -> (Refresh, Option<Warning>) {
    let result = exec.run_with_timeout("dnf", &["makecache"], DNF_MAKECACHE_TIMEOUT);
    match CommandFailure::of(&result, DNF_MAKECACHE_TIMEOUT) {
        None => (Refresh::Finished, None),
        Some(failure) => (
            Refresh::DidNotFinish,
            Some(DnfMetadataWarning::DnfMetadataRefreshFailed { failure }.into_warning()),
        ),
    }
}

/// The exit status of a command that could not be run: the shell's
/// "command not found", which the executors also give when they cannot
/// start one.
pub const COMMAND_NOT_FOUND_EXIT: i32 = 127;

/// Why a failed `dnf repoquery --installed` (run with the default
/// budget) left its packages' repos unknown: dnf could not be run at all,
/// or it ran and failed.
pub fn lookup_failure(result: &ExecResult) -> LookupFailure {
    match CommandFailure::of(result, DEFAULT_COMMAND_TIMEOUT) {
        Some(CommandFailure::Exited {
            exit_code: COMMAND_NOT_FOUND_EXIT,
        }) => LookupFailure::DnfUnavailable,
        _ => LookupFailure::QueryFailed,
    }
}

/// The warning for a failed `dnf repoquery --installed` (run with the
/// default budget): `dnf_unavailable` when dnf could not be run,
/// `dnf_source_repos_unknown` otherwise.
pub fn source_repos_unknown(result: &ExecResult) -> Option<Warning> {
    let failure = CommandFailure::of(result, DEFAULT_COMMAND_TIMEOUT)?;
    let warning = match lookup_failure(result) {
        LookupFailure::DnfUnavailable => DnfMetadataWarning::DnfUnavailable,
        LookupFailure::QueryFailed => DnfMetadataWarning::DnfSourceReposUnknown { failure },
    };
    Some(warning.into_warning())
}

/// `exec` with the subscription-manager plugin module installed for
/// `python` (`python3.9` on RHEL 9, `python3.12` on RHEL 10). The path is written out as the package installs
/// it, not built from [`SUBSCRIPTION_MANAGER_PLUGIN_MODULE`], so a wrong
/// constant fails the tests.
#[cfg(test)]
pub(crate) fn with_plugin_module(
    exec: crate::executor::mock::MockExecutor,
    python: &str,
) -> crate::executor::mock::MockExecutor {
    exec.with_dir("/usr/lib", vec![python, "systemd"])
        .with_file(
            &format!("/usr/lib/{python}/site-packages/dnf-plugins/subscription-manager.py"),
            "",
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;

    fn version(exec: MockExecutor, stdout: &str) -> MockExecutor {
        exec.with_command(
            "dnf --version",
            ExecResult {
                stdout: stdout.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
    }

    /// Whether an rpmdb query on `exec` carries the disabling option.
    fn disables_plugin(exec: &MockExecutor) -> bool {
        LocalDnf::detect(exec)
            .rpmdb_only(&["history", "list"])
            .contains(&DISABLE_SUBSCRIPTION_MANAGER)
    }

    /// The plugin's configuration, as a host may have it; never read.
    const PLUGIN_CONF: &str = "/etc/dnf/plugins/subscription-manager.conf";

    /// rpmdb queries carry the option exactly where the module is
    /// installed on dnf 4, at the literal path the RHEL 9 and RHEL 10
    /// packages put it (`subscription-manager.py`, with a hyphen),
    /// whatever the configuration says; a module of another name, the
    /// configuration alone, and dnf5 give none.
    #[test]
    fn the_plugin_is_detected_by_its_module_file_only() {
        let module = |python: &str, file: &str| {
            MockExecutor::new()
                .with_dir("/usr/lib", vec![python])
                .with_file(
                    &format!("/usr/lib/{python}/site-packages/dnf-plugins/{file}"),
                    "",
                )
        };
        let cases: Vec<(&str, MockExecutor, bool)> = vec![
            (
                "RHEL 9 module",
                version(module("python3.9", "subscription-manager.py"), "4.14.0\n"),
                true,
            ),
            (
                "RHEL 10 module",
                version(module("python3.12", "subscription-manager.py"), "4.20.0\n"),
                true,
            ),
            (
                "module, conf turns the plugin off",
                version(
                    module("python3.9", "subscription-manager.py")
                        .with_file(PLUGIN_CONF, "[main]\nenabled=0\n"),
                    "4.14.0\n",
                ),
                true,
            ),
            (
                "underscore name",
                version(module("python3.9", "subscription_manager.py"), "4.14.0\n"),
                false,
            ),
            (
                "conf, no module",
                version(
                    MockExecutor::new().with_file(PLUGIN_CONF, "[main]\nenabled=1\n"),
                    "4.14.0\n",
                ),
                false,
            ),
            (
                "module under dnf5",
                version(
                    module("python3.14", "subscription-manager.py"),
                    "dnf5 version 5.2.8.1\n",
                ),
                false,
            ),
        ];
        for (case, exec, expected) in cases {
            assert_eq!(disables_plugin(&exec), expected, "{case}");
            assert!(!exec.was_read(PLUGIN_CONF), "{case}: the conf was read");
        }
    }
}
