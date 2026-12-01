//! Data checks page for administrators and managers (port of `routers/data_checks.py`).

use axum::routing::get;
use axum::{Json, Router};
use serde_json::Value;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::data_checks;
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{QueryParams, Validator};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/data-checks", get(checks))
}

async fn checks(user: CurrentUser, params: QueryParams) -> AppResult<Json<Value>> {
    let mut v = Validator::query(&params);
    let days = v.int_range("days", 7, 0, 365);
    v.finish()?;
    if user.role != "admin" && user.role != "manager" {
        return Err(AppError::http(403, "Your role cannot open this page"));
    }
    blocking(move || data_checks::run(days).map(Json)).await
}
