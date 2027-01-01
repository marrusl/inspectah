pub mod accounts;
pub mod aggregate;
pub mod baseline;
pub mod catalog;
pub mod cmdline;
pub mod crontab;
pub mod defaults;
pub mod group_state;
pub mod locale;
pub mod machine_state;
pub mod nsswitch;
pub mod ownership_recorder;
pub mod pipeline;
pub mod redaction;
pub mod repo_ownership;
pub mod rpm_filename;
pub mod rpm_header;
pub mod selinux_config;
pub mod snapshot;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod timezone;
pub mod traits;
pub mod types;
pub mod units;
pub mod util;

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

pub fn default_true() -> bool {
    true
}

// The shared test support names this crate by its name, as the test
// binaries do.
#[cfg(test)]
extern crate self as inspectah_core;

/// Test snapshots compared with a base of their own release, which the
/// load gate and aggregation require.
#[cfg(test)]
#[allow(dead_code)]
mod own_base {
    include!("../tests/support/own_base.rs");
}
