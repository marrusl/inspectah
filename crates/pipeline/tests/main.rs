//! The crate's only integration test binary.
//!
//! The manifest sets `autotests = false`, so Cargo compiles no file in
//! `tests/` on its own: every test file must be declared here as a module,
//! or it never builds or runs. `test_files_declared` fails when one is
//! missing.

mod mount_credentials_test;
mod selinux_support;

#[path = "../../core/tests/support/test_files_declared.rs"]
mod test_files_declared;

#[path = "../../core/tests/support/own_base.rs"]
#[allow(dead_code)]
mod own_base;

mod account_plan_test;
mod archive_reader_test;
mod build_subscription_test;
mod comment_escape_test;
mod configtree_single_source_test;
mod decide_fleet_test;
mod declined_test;
mod directory_mode_export_test;
mod e2e;
mod failure_policy;
mod failure_policy_2b;
mod finding_locations_test;
mod fleet_host_provenance_test;
mod fleet_input_test;
mod fleet_kernel_arguments_test;
mod fleet_notices_test;
mod fleet_payload_groups_test;
mod gate_b_golden_test;
mod hidden_characters_test;
mod host_kernel_arguments_test;
mod instruction_injection_test;
mod kargs_plan_test;
mod kernel_rows_support;
mod links_tar_test;
mod mount_rename_test;
mod no_guard_invariant_test;
mod not_carried_aggregate_test;
mod ownership_contract_test;
mod parallel_test;
mod redaction_2b_surfaces_test;
mod redaction_2c_surfaces_test;
mod redaction_auth_names_test;
mod redaction_block_list_test;
mod redaction_key_names_test;
mod redaction_name_value_test;
mod redaction_new_surfaces_test;
mod redaction_references_test;
mod redaction_vendor_tokens_test;
mod report_js_test;
mod report_labels_test;
mod selinux_install_line_test;
mod selinux_mode_test;
mod selinux_policy_run_test;
mod smoke_render;
mod smoke_render_2b;
mod smoke_render_2c;
mod system_accounts_render_test;
mod unit_finding_test;
mod unit_plan_test;
mod users_build_test;
mod users_render_test;
mod var_data_note_test;
mod verify_base_shell_test;
mod verify_base_test;
