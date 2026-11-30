//! The passes that apply core's default rules to a snapshot.
//!
//! Core holds the rules (`inspectah_core::defaults::rules`); this module
//! fills each row's facts from what only pipeline computes (the
//! classifier, the install route, the auto-carriage class) and writes the
//! result.
//!
//! - [`decide_host`]: a scan's defaults, run by `finish_scan`.
//! - [`exclude_timers_of_excluded_cron_jobs`]: the generated-timer
//!   reconciliation, run by `finish_scan` after the defaults and by
//!   refine's projection after the operator's edits.
//! - [`check_locks`]: whether a snapshot's locks are the lock rules',
//!   run by refine at load, at resume and before an export. It writes
//!   nothing.

mod host;
mod locks;
mod reconcile;

pub use host::decide_host;
pub use locks::{LockViolation, LockedRow, check_locks};
pub use reconcile::exclude_timers_of_excluded_cron_jobs;
