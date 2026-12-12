pub mod accounts;
pub mod aggregate;
pub mod baseline;
pub mod catalog;
pub mod cmdline;
pub mod defaults;
pub mod group_state;
pub mod locale;
pub mod machine_state;
pub mod ownership_recorder;
pub mod pipeline;
pub mod redaction;
pub mod repo_ownership;
pub mod rpm_filename;
pub mod selinux_config;
pub mod snapshot;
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
