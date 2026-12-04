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
//! When [`refresh`] does not finish and the host has a metadata cache
//! from an earlier refresh, the queries read it, with the
//! subscription-manager plugin disabled ([`Refresh::Stale`]), unless the
//! plugin sets `disable_system_repos`. Otherwise the metadata queries
//! are not run
//! ([`Refresh::DidNotFinish`], which the collector records on
//! `RpmSection::metadata_refresh` for the repo-less pass after it): on a registered host that cannot reach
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
use std::collections::HashSet;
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
/// library directory: `subscription-manager.py`, with a hyphen, as
/// `dnf-plugin-subscription-manager` installs it on RHEL 9 and 10. dnf 4
/// loads every module in its plugin path that its configuration does not
/// disable, so this file, not [`SUBSCRIPTION_MANAGER_PLUGIN_CONF`], says
/// the plugin is installed.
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
    /// dnf 4 loads the subscription-manager plugin on this host: its
    /// module is installed and its configuration does not set
    /// `enabled=0`. Off on dnf5, which has no `--disableplugin` option
    /// and no such plugin, so those hosts' command lines stay as they
    /// were.
    subscription_manager: bool,
    /// The plugin's configuration sets `disable_system_repos`: when it
    /// loads, it disables every repo outside `redhat.repo`, so only a
    /// plugin-loaded dnf selects the repos the host uses.
    disable_system_repos: bool,
}

impl LocalDnf {
    /// Read the host: the plugin module's directory, its configuration,
    /// and `dnf --version` (which dnf 4 answers before it loads any
    /// plugin) only where the module is installed.
    pub fn detect(exec: &dyn Executor) -> Self {
        let conf = plugin_conf(exec);
        let subscription_manager = subscription_manager_module_installed(exec)
            && conf.enabled
            && super::dnf_vars::detect_flavor(exec) == super::dnf_vars::DnfFlavor::Dnf4;
        Self {
            subscription_manager,
            disable_system_repos: subscription_manager && conf.disable_system_repos,
        }
    }

    /// A dnf 4 host that loads the subscription-manager plugin.
    #[cfg(test)]
    pub fn with_subscription_plugin() -> Self {
        Self {
            subscription_manager: true,
            disable_system_repos: false,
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
/// the plugin reads it (Python's `ConfigParser`), with the plugin's
/// defaults where the file or a key is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PluginConf {
    /// `enabled`: the plugin loads unless this is false.
    enabled: bool,
    /// `disable_system_repos`: the plugin disables every repo outside
    /// `redhat.repo`. Absent means off.
    disable_system_repos: bool,
}

/// Read [`SUBSCRIPTION_MANAGER_PLUGIN_CONF`], which the plugin reads with
/// Python's `ConfigParser`. Only a plainly written file is read for its
/// values: `[section]` headers, each once; `name = value` or
/// `name: value` lines (the first `=` or `:` separates), each option
/// once per section, names in any case; blank lines; and `#` or `;`
/// comment lines, none of them indented. In such a file `enabled` and
/// `disable_system_repos` in `[main]` are read as `getboolean` reads
/// them. A missing or unreadable file is the plugin's defaults: enabled,
/// and `disable_system_repos` off.
///
/// Anything else (an indented line, which `ConfigParser` reads as a
/// continuation of the option above it; a repeated option or section,
/// which its strict mode refuses; a line it cannot parse; or a value
/// `getboolean` refuses) is not interpreted: the plugin counts as
/// enabled, so rpmdb queries still disable it, and
/// `disable_system_repos` as on, so no plugin-less query reads repos the
/// plugin may disable.
fn plugin_conf(exec: &dyn Executor) -> PluginConf {
    let defaults = PluginConf {
        enabled: true,
        disable_system_repos: false,
    };
    let Ok(text) = exec.read_file(Path::new(SUBSCRIPTION_MANAGER_PLUGIN_CONF)) else {
        return defaults;
    };
    read_plain_plugin_conf(&text).unwrap_or(PluginConf {
        enabled: true,
        disable_system_repos: true,
    })
}

/// [`plugin_conf`]'s reading of a plainly written file; `None` when the
/// file holds anything it does not read.
fn read_plain_plugin_conf(text: &str) -> Option<PluginConf> {
    let mut conf = PluginConf {
        enabled: true,
        disable_system_repos: false,
    };
    let mut sections: HashSet<&str> = HashSet::new();
    let mut options: HashSet<String> = HashSet::new();
    let mut section: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return None;
        }
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(name) = trimmed.strip_prefix('[') {
            let name = name.strip_suffix(']')?;
            if !sections.insert(name) {
                return None;
            }
            section = Some(name);
            options.clear();
            continue;
        }
        let at = trimmed.find(['=', ':'])?;
        let (key, value) = (
            trimmed[..at].trim().to_ascii_lowercase(),
            trimmed[at + 1..].trim(),
        );
        section?;
        if key.is_empty() || !options.insert(key.clone()) {
            return None;
        }
        if section != Some("main") {
            continue;
        }
        match key.as_str() {
            "enabled" => conf.enabled = ini_bool(value)?,
            "disable_system_repos" => conf.disable_system_repos = ini_bool(value)?,
            _ => {}
        }
    }
    Some(conf)
}

/// A boolean as `ConfigParser.getboolean` reads one, in any case; `None`
/// for a value it refuses.
fn ini_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// Whether the metadata cache was refreshed, so the metadata queries can
/// run ([`MetadataRefresh`]).
pub use inspectah_core::types::rpm::MetadataRefresh as Refresh;

/// Run `dnf -C dnf_args` (through `env` with `env` set, when it is not
/// empty), a cache-only metadata query, with the default budget, as the
/// refresh allows: as is after it finished, with the subscription-manager
/// plugin disabled where it loads over a stale cache, and not at all
/// when it did not finish. `Err` carries the warning for a query that
/// failed or was not run.
pub fn query(
    refresh: Refresh,
    exec: &dyn Executor,
    query: DnfMetadataQuery,
    env: &[&str],
    dnf_args: &[&str],
) -> Result<ExecResult, Warning> {
    let flags: &[&str] = match refresh {
        Refresh::DidNotFinish => {
            return Err(query_warning(query, QueryFailure::RefreshDidNotFinish));
        }
        Refresh::Finished
        | Refresh::Stale {
            disable_subscription_manager: false,
        } => &[CACHE_ONLY],
        Refresh::Stale {
            disable_subscription_manager: true,
        } => &[DISABLE_SUBSCRIPTION_MANAGER, CACHE_ONLY],
    };
    let dnf: Vec<&str> = flags.iter().chain(dnf_args).copied().collect();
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
/// is the one the subscription-manager plugin regenerates.
///
/// When it fails or times out and the host has a metadata cache
/// ([`has_metadata_cache`]), the queries read that cache
/// ([`Refresh::Stale`]), with the subscription-manager plugin disabled
/// where it loads, since it would wait on its server again; the warning
/// says the answers may be out of date. Not where the plugin sets
/// `disable_system_repos`: without it dnf would read repos the plugin
/// disables. There, and with no cache, the queries are skipped
/// ([`Refresh::DidNotFinish`]) and the warning says so.
pub fn refresh(exec: &dyn Executor, dnf: LocalDnf) -> (Refresh, Option<Warning>) {
    let result = exec.run_with_timeout("dnf", &["makecache"], DNF_MAKECACHE_TIMEOUT);
    let Some(failure) = CommandFailure::of(&result, DNF_MAKECACHE_TIMEOUT) else {
        return (Refresh::Finished, None);
    };
    if !dnf.disable_system_repos && has_metadata_cache(exec) {
        (
            Refresh::Stale {
                disable_subscription_manager: dnf.subscription_manager,
            },
            Some(DnfMetadataWarning::DnfMetadataStale { failure }.into_warning()),
        )
    } else {
        (
            Refresh::DidNotFinish,
            Some(DnfMetadataWarning::DnfMetadataRefreshFailed { failure }.into_warning()),
        )
    }
}

/// dnf 4's system cache directory: one directory per repo cached,
/// `<repoid>-<hash>`.
pub const DNF_CACHE_DIR: &str = "/var/cache/dnf";

/// The file a repo's cache directory holds once dnf has downloaded its
/// metadata, relative to that directory.
pub const CACHED_REPOMD: &str = "repodata/repomd.xml";

/// Whether some repo's metadata is in [`DNF_CACHE_DIR`]. A cache emptied
/// by `dnf clean all` holds no repo directory (RHEL 9 leaves only
/// `expired_repos.json`).
fn has_metadata_cache(exec: &dyn Executor) -> bool {
    let Ok(entries) = exec.read_dir(Path::new(DNF_CACHE_DIR)) else {
        return false;
    };
    entries
        .iter()
        .any(|name| exec.file_exists(&Path::new(DNF_CACHE_DIR).join(name).join(CACHED_REPOMD)))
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
/// `python` (`python3.9` on RHEL 9, `python3.12` on RHEL 10), and no
/// plugin configuration. The path is written out as the package installs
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
                "module, Enabled: no (ConfigParser key case and delimiter)",
                conf(
                    version(
                        with_plugin_module(MockExecutor::new(), "python3.9"),
                        "4.14.0\n",
                    ),
                    "# comment\n[main]\nEnabled : no\n",
                ),
                false,
            ),
            (
                "module, enabled=0 repeated: not read, counted enabled",
                conf(
                    version(
                        with_plugin_module(MockExecutor::new(), "python3.9"),
                        "4.14.0\n",
                    ),
                    "[main]\nenabled=0\nenabled=0\n",
                ),
                true,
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

    /// The installed module, at the literal path the RHEL 9 and RHEL 10
    /// packages put it (`subscription-manager.py`, with a hyphen), is the
    /// plugin; a module of another name in the same directory is not.
    #[test]
    fn the_installed_module_paths_are_the_plugin() {
        for (python, dnf) in [("python3.9", "4.14.0\n"), ("python3.12", "4.20.0\n")] {
            let installed = version(
                MockExecutor::new()
                    .with_dir("/usr/lib", vec![python])
                    .with_file(
                        &format!(
                            "/usr/lib/{python}/site-packages/dnf-plugins/subscription-manager.py"
                        ),
                        "",
                    ),
                dnf,
            );
            assert!(disables_plugin(&installed), "{python}");
            let other = version(
                MockExecutor::new()
                    .with_dir("/usr/lib", vec![python])
                    .with_file(
                        &format!(
                            "/usr/lib/{python}/site-packages/dnf-plugins/subscription_manager.py"
                        ),
                        "",
                    ),
                dnf,
            );
            assert!(!disables_plugin(&other), "{python}");
        }
    }
}
