//! API tests: the pytest files of `backend/tests` ported to Rust, one module per file with the
//! same test names. All of them share one test binary (one build, one link) and run one at a
//! time against a fresh in-process app; see `common/mod.rs` and `README.md`.

#[macro_use]
#[path = "../common/mod.rs"]
mod common;

mod test_auth;
mod test_calc_field;
mod test_calc_lab;
mod test_deploy;
mod test_eng_wall_slope;
mod test_erp_lab;
mod test_field_qc;
mod test_lab_ext;
mod test_records;
mod test_security;
mod test_signup;
mod test_users;
mod test_workflow;
