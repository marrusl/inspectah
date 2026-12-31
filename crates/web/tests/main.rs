//! The crate's only integration test binary.
//!
//! The manifest sets `autotests = false`, so Cargo compiles no file in
//! `tests/` on its own: every test file must be declared here as a module,
//! or it never builds or runs. `test_files_declared` fails when one is
//! missing.

#[path = "../../core/tests/support/test_files_declared.rs"]
mod test_files_declared;

#[path = "../../core/tests/support/own_base.rs"]
#[allow(dead_code)]
mod own_base;

// The collector-driven hosts the scan tests use, shared by the modules
// below that build sessions from collector output.
#[path = "../../cli/tests/support/sysctl_hosts.rs"]
mod sysctl_hosts;
#[path = "../../cli/tests/support/unit_hosts.rs"]
mod unit_hosts;
// The argument rows the scan writes for a hand-built kernel command line.
#[path = "../../pipeline/tests/kernel_rows_support.rs"]
mod kernel_rows_support;

mod aggregate_api_test;
mod aggregate_dto_test;
mod api_test;
mod config_advisory_resume_test;
mod contract_snapshots;
mod crontab_api_test;
mod decision_surface_test;
mod e2e_fixtures_test;
mod e2e_presets;
mod fixture_round_trip_test;
mod fixture_structure_test;
mod fleet_repo_switch_test;
mod fleet_upload_test;
mod kernel_argument_api_test;
mod machine_state_api_test;
mod row_families;
mod scheduled_hosts;
mod scheduled_outcome_test;
mod system_tuning_fixtures_test;
mod units_presets;

/// `snap` as the scan writes it: with the scan's defaults
/// (`decide_host`), which refine reads and never recomputes on a single
/// host.
fn scanned(
    mut snap: inspectah_core::snapshot::InspectionSnapshot,
) -> inspectah_core::snapshot::InspectionSnapshot {
    inspectah_pipeline::defaults::decide_host(&mut snap);
    snap
}
