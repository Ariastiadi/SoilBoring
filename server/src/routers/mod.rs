//! HTTP routes, one module per Python router. Each exposes `pub fn router() -> Router<AppState>`
//! with full paths (`/api/...`); [`crate::app::build`] merges them.

pub mod ai;
pub mod audit;
pub mod auth;
pub mod dashboard;
pub mod data_checks;
pub mod records;
pub mod summaries;
pub mod testing;
pub mod users;
pub mod workflow;
pub mod worksheets;
