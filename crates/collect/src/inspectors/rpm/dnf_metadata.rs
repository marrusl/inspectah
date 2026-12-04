//! The dnf queries that read repository metadata, and the one refresh
//! that feeds them.
//!
//! `dnf group list`, `dnf group info`, `dnf repolist` and
//! `dnf repoquery --available` need the host's repository metadata. With
//! a cold or expired cache, the first of them rebuilds it, which took 48
//! to 56 s on RHEL 9.8 (dnf 4.14 also indexes filelists) and 21 to 25 s
//! on RHEL 10.2: past, or close to, the executor's default budget. So the
//! rpm collector runs [`refresh`] once, with its own budget, and every
//! metadata query after it runs cache-only ([`CACHE_ONLY`]), so each one
//! answers in seconds from the same metadata. The queries that read only
//! the rpmdb (`repoquery --installed`, `--userinstalled`,
//! `history list`) need neither.

use inspectah_core::traits::executor::{DEFAULT_COMMAND_TIMEOUT, ExecResult, Executor};
use inspectah_core::types::rpm::{CommandFailure, DnfMetadataQuery, DnfMetadataWarning};
use inspectah_core::types::warnings::Warning;
use std::time::Duration;

/// The budget for `dnf makecache`. A cold RHEL 9.8 cache took 54 s to
/// build at 40 to 59 MB/s, so this leaves room for a slow mirror, a
/// Satellite or a proxy.
pub const DNF_MAKECACHE_TIMEOUT: Duration = Duration::from_secs(300);

/// dnf's cache-only option: answer from the cache [`refresh`] built, and
/// never refresh metadata mid-scan.
pub const CACHE_ONLY: &str = "-C";

/// Run `dnf makecache` once, with [`DNF_MAKECACHE_TIMEOUT`]: not
/// `--timer`, which skips on battery or a metered link. When it fails or
/// times out (an air-gapped host), the cache-only queries still run
/// against whatever cache the host has, and this returns the warning
/// saying so.
pub fn refresh(exec: &dyn Executor) -> Option<Warning> {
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
