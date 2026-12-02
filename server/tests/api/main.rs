//! API tests: the HTTP API contract, one module per area (they replaced the former pytest suite
//! and keep its test names). All of them share one test binary (one build, one link) and run one at a
//! time against a fresh in-process app; see `common/mod.rs` and `README.md`.

#[macro_use]
#[path = "../common/mod.rs"]
mod common;

mod test_ags;
mod test_ags_import;
mod test_ai_and_analytics;
mod test_auth;
mod test_calc_field;
mod test_calc_lab;
mod test_cli;
mod test_client_reports;
mod test_deploy;
mod test_details;
mod test_eng_wall_slope;
mod test_erp_commercial;
mod test_erp_lab;
mod test_erp_ops;
mod test_erp_work;
mod test_field_qc;
mod test_lab_ext;
mod test_records;
mod test_regressions;
mod test_reports;
mod test_security;
mod test_signup;
mod test_tools;
mod test_users;
mod test_workflow;
