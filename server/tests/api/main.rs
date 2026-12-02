//! API tests: the pytest files of `backend/tests` ported to Rust, one module per file with the
//! same test names. All of them share one test binary (one build, one link) and run one at a
//! time against a fresh in-process app; see `common/mod.rs` and `README.md`.

#[macro_use]
#[path = "../common/mod.rs"]
mod common;

mod test_auth;
mod test_client_reports;
mod test_deploy;
mod test_erp_commercial;
mod test_erp_ops;
mod test_erp_work;
mod test_records;
mod test_security;
mod test_signup;
mod test_users;
mod test_workflow;
