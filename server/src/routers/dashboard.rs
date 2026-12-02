//! The dashboard: KPIs, narrative and distributions of the borehole logs (port of
//! `routers/dashboard.py`).

use axum::routing::get;
use axum::{Json, Router};
use serde_json::Value;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{QueryParams, Validator};
use crate::{analytics, dashboard_charts, hooks};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/dashboard", get(dashboard))
}

fn unavailable() -> AppError {
    AppError::http(503, "Borehole logs are not available")
}

async fn dashboard(_user: CurrentUser, params: QueryParams) -> AppResult<Json<Value>> {
    let mut v = Validator::query(&params);
    let lang = v.str_pattern("lang", Some("en"), "^(en|id)$", |s| s == "en" || s == "id");
    v.finish()?;
    blocking(move || {
        let rows = hooks::LOAD_REPORTS.ok_or_else(unavailable)?()?;
        let mut out = analytics::build_dashboard_report(&rows, &lang);
        let details = hooks::ALL_DETAILS.ok_or_else(unavailable)?()?;
        out.extend(dashboard_charts::distributions(&rows, &details));
        Ok(Json(Value::Object(out)))
    })
    .await
}
