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
//! ([`Refresh::DidNotFinish`]): on a registered host that cannot reach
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

/// The subscription-manager plugin's configuration. dnf 4 loads the
/// plugin without it: only an explicit `enabled=0` in `[main]` keeps it
/// from loading ([`plugin_conf`]). Its presence says nothing about
/// whether the host is registered.
pub const SUBSCRIPTION_MANAGER_PLUGIN_CONF: &str = "/etc/dnf/plugins/subscription-manager.conf";

/// The directory holding each python3 library directory: dnf 4's plugin
/// path is `<python3 purelib>/dnf-plugins`, which is
/// `/usr/lib/python3.9/site-packages/dnf-plugins` on RHEL 9 and
/// `/usr/lib/python3.12/site-packages/dnf-plugins` on RHEL 10.
pub const PYTHON_LIB_PARENT: &str = "/usr/lib";

/// The name prefix of a python3 library directory under
/// [`PYTHON_LIB_PARENT`] (`python3.9`, `python3.12`).
pub const PYTHON3_LIB_PREFIX: &str = "python3.";

/// The subscription-manager dnf 4 plugin module, relative to a python3
/// library directory. dnf 4 loads every module in its plugin path that
/// its configuration does not disable, so this file, not
/// [`SUBSCRIPTION_MANAGER_PLUGIN_CONF`], says the plugin is installed.
pub const SUBSCRIPTION_MANAGER_PLUGIN_MODULE: &str =
    "site-packages/dnf-plugins/subscription_manager.py";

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
    /// dnf 4 loads the subscription-manager plugin on this host: its
    /// module is installed and its configuration does not set
    /// `enabled=0`. Off on dnf5, which has no `--disableplugin` option
    /// and no such plugin, so those hosts' command lines stay as they
    /// were.
    subscription_manager: bool,
}

impl LocalDnf {
    /// Read the host: the plugin module's directory, its configuration,
    /// and `dnf --version` (which dnf 4 answers before it loads any
    /// plugin) only where the module is installed.
    pub fn detect(exec: &dyn Executor) -> Self {
        let subscription_manager = subscription_manager_module_installed(exec)
            && plugin_conf(exec).enabled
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

/// What [`SUBSCRIPTION_MANAGER_PLUGIN_CONF`]'s `[main]` section sets, as
/// dnf 4 reads it, with dnf's default where the file or a key is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PluginConf {
    /// `enabled`: the plugin loads unless this is false.
    enabled: bool,
}

/// Read [`SUBSCRIPTION_MANAGER_PLUGIN_CONF`]. A missing or unreadable
/// file is dnf's default: enabled.
fn plugin_conf(exec: &dyn Executor) -> PluginConf {
    let mut conf = PluginConf { enabled: true };
    let Ok(text) = exec.read_file(Path::new(SUBSCRIPTION_MANAGER_PLUGIN_CONF)) else {
        return conf;
    };
    let mut in_main = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main = line == "[main]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !in_main {
            continue;
        }
        let Some(value) = ini_bool(value.trim()) else {
            continue;
        };
        if key.trim() == "enabled" {
            conf.enabled = value;
        }
    }
    conf
}

/// An ini boolean as dnf's configuration parser reads one; `None` for a
/// value it would not accept, which leaves the default.
fn ini_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// Whether the metadata cache was refreshed, so the metadata queries can
/// run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// `dnf makecache` finished: the cache-only queries read fresh
    /// metadata.
    Finished,
    /// `dnf makecache` failed or ran out of [`DNF_MAKECACHE_TIMEOUT`]: the
    /// metadata queries are not run, and each is recorded as unknown
    /// ([`Refresh::query`]).
    DidNotFinish,
}

/// The wire code of the warning [`refresh`] returns when `makecache` did
/// not finish: how the scan's later passes read the outcome back from
/// the snapshot's warnings ([`Refresh::recorded_in`]).
const REFRESH_FAILED_CODE: &str = "dnf_metadata_refresh_failed";

impl Refresh {
    /// The outcome of the rpm collector's [`refresh`], read from the
    /// scan's `warnings`: [`Refresh::DidNotFinish`] when it recorded the
    /// refresh failure. The repo-less pass runs after collection and asks
    /// the same metadata.
    pub fn recorded_in(warnings: &[Warning]) -> Self {
        if warnings
            .iter()
            .any(|w| w.code() == Some(REFRESH_FAILED_CODE))
        {
            Refresh::DidNotFinish
        } else {
            Refresh::Finished
        }
    }

    /// Run `cmd args`, a cache-only metadata query, with the default
    /// budget when the refresh finished. `Err` carries the warning for a
    /// query that failed or was not run.
    pub fn query(
        self,
        exec: &dyn Executor,
        query: DnfMetadataQuery,
        cmd: &str,
        args: &[&str],
    ) -> Result<ExecResult, Warning> {
        if self == Refresh::DidNotFinish {
            return Err(query_warning(query, QueryFailure::RefreshDidNotFinish));
        }
        let result = exec.run(cmd, args);
        match CommandFailure::of(&result, DEFAULT_COMMAND_TIMEOUT) {
            None => Ok(result),
            Some(failure) => Err(query_warning(query, failure.into())),
        }
    }
}

fn query_warning(query: DnfMetadataQuery, failure: QueryFailure) -> Warning {
    DnfMetadataWarning::DnfQueryFailed { query, failure }.into_warning()
}

/// Run `dnf makecache` once, with [`DNF_MAKECACHE_TIMEOUT`] and every
/// plugin: not `--timer`, which skips on battery or a metered link. Run
/// it before the repo files are captured, so the captured `redhat.repo`
/// is the one the subscription-manager plugin regenerates. When it fails
/// or times out, the warning says so.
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

/// The `dnf_source_repos_unknown` warning for a failed
/// `dnf repoquery --installed` (run with the default budget).
pub fn source_repos_unknown(result: &ExecResult) -> Option<Warning> {
    CommandFailure::of(result, DEFAULT_COMMAND_TIMEOUT)
        .map(|failure| DnfMetadataWarning::DnfSourceReposUnknown { failure }.into_warning())
}

/// `exec` with the subscription-manager plugin module installed for
/// `python` (`python3.9` on RHEL 9, `python3.12` on RHEL 10), and no
/// plugin configuration.
#[cfg(test)]
pub(crate) fn with_plugin_module(
    exec: crate::executor::mock::MockExecutor,
    python: &str,
) -> crate::executor::mock::MockExecutor {
    exec.with_dir(PYTHON_LIB_PARENT, vec![python, "systemd"])
        .with_file(
            &format!("{PYTHON_LIB_PARENT}/{python}/{SUBSCRIPTION_MANAGER_PLUGIN_MODULE}"),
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

    /// dnf 4 loads the plugin from its module whether or not its
    /// configuration exists, and only `enabled=0` (or another false
    /// value) keeps it out; the configuration without the module loads
    /// nothing, and dnf5 has neither the plugin nor the option.
    #[test]
    fn the_plugin_is_detected_by_its_module() {
        let conf =
            |exec: MockExecutor, text: &str| exec.with_file(SUBSCRIPTION_MANAGER_PLUGIN_CONF, text);
        let cases: Vec<(&str, MockExecutor, bool)> = vec![
            (
                "RHEL 9 module, no conf",
                version(
                    with_plugin_module(MockExecutor::new(), "python3.9"),
                    "4.14.0\n",
                ),
                true,
            ),
            (
                "RHEL 10 module, no conf",
                version(
                    with_plugin_module(MockExecutor::new(), "python3.12"),
                    "4.20.0\n",
                ),
                true,
            ),
            (
                "module, enabled=1",
                conf(
                    version(
                        with_plugin_module(MockExecutor::new(), "python3.9"),
                        "4.14.0\n",
                    ),
                    "[main]\nenabled=1\n",
                ),
                true,
            ),
            (
                "module, enabled=0",
                conf(
                    version(
                        with_plugin_module(MockExecutor::new(), "python3.9"),
                        "4.14.0\n",
                    ),
                    "[main]\nenabled = 0\ndisable_system_repos=0\n",
                ),
                false,
            ),
            (
                "module, enabled=False",
                conf(
                    version(
                        with_plugin_module(MockExecutor::new(), "python3.12"),
                        "4.20.0\n",
                    ),
                    "[main]\nenabled=False\n",
                ),
                false,
            ),
            (
                "module, enabled=0 outside [main]",
                conf(
                    version(
                        with_plugin_module(MockExecutor::new(), "python3.9"),
                        "4.14.0\n",
                    ),
                    "[main]\nenabled=1\n[other]\nenabled=0\n",
                ),
                true,
            ),
            (
                "conf, no module",
                conf(
                    version(MockExecutor::new(), "4.14.0\n"),
                    "[main]\nenabled=1\n",
                ),
                false,
            ),
            (
                "module under dnf5",
                version(
                    with_plugin_module(MockExecutor::new(), "python3.14"),
                    "dnf5 version 5.2.8.1\n",
                ),
                false,
            ),
        ];
        for (case, exec, expected) in cases {
            assert_eq!(disables_plugin(&exec), expected, "{case}");
        }
    }
}
