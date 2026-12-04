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

/// The dnf 4 plugin configuration present where the subscription-manager
/// plugin is installed (`dnf-plugin-subscription-manager`). Its presence
/// says nothing about whether the host is registered.
pub const SUBSCRIPTION_MANAGER_PLUGIN_CONF: &str = "/etc/dnf/plugins/subscription-manager.conf";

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
    /// The host's dnf 4 has the subscription-manager plugin installed.
    /// Off on dnf5, which has no `--disableplugin` option and no such
    /// plugin, and where the plugin's configuration is absent, so those
    /// hosts' command lines stay as they were.
    subscription_manager: bool,
}

impl LocalDnf {
    /// Read the host: one file check, and `dnf --version` (which dnf 4
    /// answers before it loads any plugin) only where the plugin is
    /// installed.
    pub fn detect(exec: &dyn Executor) -> Self {
        let subscription_manager = exec.file_exists(Path::new(SUBSCRIPTION_MANAGER_PLUGIN_CONF))
            && super::dnf_vars::detect_flavor(exec) == super::dnf_vars::DnfFlavor::Dnf4;
        Self {
            subscription_manager,
        }
    }

    /// A dnf 4 host with the subscription-manager plugin installed.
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
