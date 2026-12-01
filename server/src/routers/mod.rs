//! HTTP routes, one module per Python router. Each exposes `pub fn router() -> Router<AppState>`
//! with full paths (`/api/...`); [`crate::app::build`] merges them.

pub mod ags_import;
pub mod audit;
pub mod auth;
pub mod boreholes;
pub mod export;
pub mod records;
pub mod reports;
pub mod summaries;
pub mod testing;
pub mod users;
pub mod workflow;
pub mod worksheets;
