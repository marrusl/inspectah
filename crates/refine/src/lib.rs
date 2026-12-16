pub mod aggregate;
pub mod autosave;
pub mod baseline_summary;
pub mod classify;
/// Moved to `inspectah_core`, where the scan's render reads it too.
pub use inspectah_core::group_state;
pub mod normalize;
pub mod projection;
pub mod repo_index;
pub mod session;
pub mod tarball;
pub mod types;

#[cfg(test)]
mod archive_agreement_tests;

/// Test snapshots compared with a base of their own release, which the
/// load gate requires.
#[cfg(test)]
#[allow(dead_code)]
mod own_base {
    include!("../../core/tests/support/own_base.rs");
}
