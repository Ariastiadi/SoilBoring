//! The activity log (the `/api/audit` route of `routers/boreholes.py`, served by the core).

use axum::routing::get;
use axum::{Json, Router};
use serde_json::Value;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{QueryParams, Validator};
use crate::{audit, hooks, py};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/audit", get(activity))
}

/// Admins see everything; other users see the history of one borehole (target).
async fn activity(user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let target = q.opt_str("target", 254);
    let limit = q.int_range("limit", 200, 1, 1000) as usize;
    q.finish()?;
    blocking(move || {
        if !user.is_admin() {
            let Some(target) = target.filter(|t| !t.is_empty()) else {
                return Err(AppError::http(
                    403,
                    "Admin privileges are required to see all activity",
                ));
            };
            let report = match hooks::GET_REPORT {
                Some(get_report) => get_report(&target)?,
                None => None,
            };
            let report = report.ok_or_else(|| AppError::http(404, "Report not found"))?;
            let borehole = report.get("BoreholeID").map(py::str_of).unwrap_or_default();
            // Only the history of that log; account events stay admin-only.
            return Ok(Json(Value::Array(audit::list_events(
                Some(&borehole),
                None,
                limit,
                true,
            )?)));
        }
        Ok(Json(Value::Array(audit::list_events(
            target.as_deref(),
            None,
            limit,
            false,
        )?)))
    })
    .await
}
