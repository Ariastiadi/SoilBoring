//! HTTP routes, one module per Python router. Each exposes `pub fn router() -> Router<AppState>`
//! with full paths (`/api/...`); [`crate::app::build`] merges them.

pub mod ags_import;
pub mod ai;
pub mod audit;
pub mod auth;
pub mod boreholes;
pub mod client_reports;
pub mod dashboard;
pub mod data_checks;
pub mod erp_commercial;
pub mod erp_ops;
pub mod erp_work;
pub mod export;
pub mod records;
pub mod reports;
pub mod summaries;
pub mod testing;
pub mod users;
pub mod workflow;
pub mod worksheets;
