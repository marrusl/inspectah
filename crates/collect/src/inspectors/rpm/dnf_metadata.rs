//! The dnf queries that read repository metadata, the one refresh that
//! feeds them, and how every dnf call keeps off the network.
//!
//! `dnf group list`, `dnf group info`, `dnf repolist` and
//! `dnf repoquery --available` need the host's repository metadata. With
//! a cold or expired cache, the first of them rebuilds it, which took 48
//! to 56 s on RHEL 9.8 (dnf 4.14 also indexes filelists) and 21 to 25 s
//! on RHEL 10.2: past, or close to, the executor's default budget. So the
//! rpm collector runs [`refresh`] once, with its own budget, and every
//! metadata query after it runs cache-only ([`LocalDnf::cache_only`]), so
//! each one answers in seconds from the same metadata. The queries that
//! read only the rpmdb (`repoquery --installed`, `--userinstalled`,
//! `history list`) need neither ([`LocalDnf::rpmdb_only`]).
//!
//! On a host registered with subscription-manager, dnf 4 loads the
//! subscription-manager plugin on every call, cache-only and rpmdb-only
//! ones included, and the plugin contacts its server before dnf reads
//! anything. With the network blocked, each call hangs there until the
//! executor kills it. So every call except `dnf makecache` runs with that
//! plugin disabled ([`LocalDnf`]), and [`refresh`] first asks one
//! cache-only call with the plugin loaded, under a short budget, whether
//! the plugin can reach its server at all.

use inspectah_core::traits::executor::{DEFAULT_COMMAND_TIMEOUT, ExecResult, Executor};
use inspectah_core::types::rpm::{CommandFailure, DnfMetadataQuery, DnfMetadataWarning};
use inspectah_core::types::warnings::Warning;
use std::path::Path;
use std::time::Duration;

/// The budget for `dnf makecache`. A cold RHEL 9.8 cache took 54 s to
/// build at 40 to 59 MB/s, so this leaves room for a slow mirror, a
/// Satellite or a proxy.
pub const DNF_MAKECACHE_TIMEOUT: Duration = Duration::from_secs(300);

/// The budget for the reachability probe [`refresh`] runs before
/// `dnf makecache` on a registered host. Online, the probe is a
/// cache-only `repolist` that answered in about 1 s on RHEL 9.8 and
/// 10.2, plugin included; offline, it hangs in the plugin for as long as
/// it is allowed. This is the whole extra cost of an offline scan.
pub const DNF_PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// dnf's cache-only option: answer from the cache [`refresh`] built, and
/// never refresh metadata mid-scan.
pub const CACHE_ONLY: &str = "-C";

/// The dnf 4 plugin configuration that marks a host with the
/// subscription-manager plugin installed (`dnf-plugin-subscription-manager`).
pub const SUBSCRIPTION_MANAGER_PLUGIN_CONF: &str = "/etc/dnf/plugins/subscription-manager.conf";

/// Disables the subscription-manager plugin for one dnf 4 call. The
/// plugin refreshes entitlements and `redhat.repo` from its server when
/// dnf loads it; no query the collector runs needs that, and `makecache`,
/// which runs with it, has just done it.
pub const DISABLE_SUBSCRIPTION_MANAGER: &str = "--disableplugin=subscription-manager";

/// How to run dnf on this host so a call reads only local data: the
/// rpmdb, or the metadata cache.
///
/// Only the subscription-manager plugin needs disabling: the other
/// plugins a RHEL host carries (product-id, the dnf-plugins-core
/// commands, versionlock) reach no server in a query, and versionlock
/// changes what a query answers, so `--noplugins` would be wrong.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalDnf {
    /// The host's dnf 4 has the subscription-manager plugin installed.
    /// Off on dnf5, which has no `--disableplugin` option and no such
    /// plugin, and on hosts without the plugin, so their command lines
    /// stay as they were.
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

    /// A host whose dnf loads the subscription-manager plugin.
    #[cfg(test)]
    pub fn registered() -> Self {
        Self {
            subscription_manager: true,
        }
    }

    /// The options that keep a call off the network, before its command.
    fn flags(self) -> &'static [&'static str] {
        if self.subscription_manager {
            &[DISABLE_SUBSCRIPTION_MANAGER]
        } else {
            &[]
        }
    }

    /// The dnf arguments for a query that reads only the rpmdb: `args`,
    /// after the options that keep it off the network.
    pub fn rpmdb_only<'a>(self, args: &[&'a str]) -> Vec<&'a str> {
        self.flags().iter().chain(args).copied().collect()
    }

    /// The dnf arguments for a query that reads the metadata cache:
    /// `args`, after [`CACHE_ONLY`] and the options that keep it off the
    /// network.
    pub fn cache_only<'a>(self, args: &[&'a str]) -> Vec<&'a str> {
        std::iter::once(&CACHE_ONLY)
            .chain(self.flags())
            .chain(args)
            .copied()
            .collect()
    }
}

/// Run `dnf makecache` once, with [`DNF_MAKECACHE_TIMEOUT`]: not
/// `--timer`, which skips on battery or a metered link. When it fails or
/// times out, the cache-only queries still run against whatever cache
/// the host has, and this returns the warning saying so.
///
/// On a host with the subscription-manager plugin, a cache-only
/// `repolist` with the plugin loaded goes first, under
/// [`DNF_PROBE_TIMEOUT`]. If it times out, the plugin cannot reach its
/// server, and neither would `makecache`: it is skipped, so an offline
/// scan spends that budget instead of [`DNF_MAKECACHE_TIMEOUT`]. Only a
/// timeout counts: a probe that exits non-zero (no cache yet) answered,
/// so the host is reachable. dnf's own proxy settings apply to both.
pub fn refresh(exec: &dyn Executor, dnf: LocalDnf) -> Option<Warning> {
    if dnf.subscription_manager {
        let probe = exec.run_with_timeout(
            "dnf",
            &[CACHE_ONLY, "-q", "repolist", "--enabled"],
            DNF_PROBE_TIMEOUT,
        );
        if probe.timed_out() {
            return Some(
                DnfMetadataWarning::DnfMetadataRefreshSkipped {
                    seconds: DNF_PROBE_TIMEOUT.as_secs(),
                }
                .into_warning(),
            );
        }
    }
    let result = exec.run_with_timeout("dnf", &["makecache"], DNF_MAKECACHE_TIMEOUT);
    CommandFailure::of(&result, DNF_MAKECACHE_TIMEOUT)
        .map(|failure| DnfMetadataWarning::DnfMetadataRefreshFailed { failure }.into_warning())
}

/// The warning for a cache-only `query` that `result` (run with the
/// default budget) reports failed, or `None` when it succeeded.
pub fn query_failed(query: DnfMetadataQuery, result: &ExecResult) -> Option<Warning> {
    CommandFailure::of(result, DEFAULT_COMMAND_TIMEOUT)
        .map(|failure| DnfMetadataWarning::DnfQueryFailed { query, failure }.into_warning())
}

/// The `dnf_source_repos_unknown` warning for a failed
/// `dnf repoquery --installed` (run with the default budget).
pub fn source_repos_unknown(result: &ExecResult) -> Option<Warning> {
    CommandFailure::of(result, DEFAULT_COMMAND_TIMEOUT)
        .map(|failure| DnfMetadataWarning::DnfSourceReposUnknown { failure }.into_warning())
}
