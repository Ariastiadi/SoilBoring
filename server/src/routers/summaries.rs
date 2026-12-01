//! Weekly and monthly summaries of the logs (port of `routers/summaries.py`). The report itself
//! is `analytics.build_summary_report`, reached through `hooks::SUMMARY_REPORT`.

use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use serde_json::Value;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::models::strptime;
use crate::validate::{QueryParams, Validator};
use crate::{hooks, storage};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/summaries", get(summaries))
}

fn parse_date(value: Option<&str>, label: &str) -> AppResult<Option<NaiveDate>> {
    match value {
        None | Some("") => Ok(None),
        Some(text) => strptime(text, "%Y-%m-%d")
            .map(Some)
            .ok_or_else(|| AppError::http(400, format!("Invalid {label}; use YYYY-MM-DD"))),
    }
}

async fn summaries(_user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let period = q.literal("period", &["weekly", "monthly"]);
    let start_date = q.opt_str("start_date", usize::MAX);
    let end_date = q.opt_str("end_date", usize::MAX);
    let month = q
        .raw("month")
        .is_some()
        .then(|| q.int_range("month", 0, 1, 12));
    let year = q
        .raw("year")
        .is_some()
        .then(|| q.int_range("year", 0, 2000, 2100));
    let lang = q.str_pattern("lang", Some("en"), "^(en|id)$", |s| s == "en" || s == "id");
    q.finish()?;
    blocking(move || {
        let reports = storage::load_reports()?;
        let start_dt = parse_date(start_date.as_deref(), "start_date")?;
        let end_dt = parse_date(end_date.as_deref(), "end_date")?;
        let given = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
        if period == "weekly" {
            if given(&start_date) != given(&end_date) {
                return Err(AppError::http(
                    400,
                    "Provide both start_date and end_date for weekly summaries",
                ));
            }
            if let (Some(s), Some(e)) = (start_dt, end_dt) {
                if s > e {
                    return Err(AppError::http(400, "start_date must be before end_date"));
                }
            }
        } else if month.is_none() != year.is_none() {
            return Err(AppError::http(
                400,
                "Provide both month and year for monthly summaries",
            ));
        }
        let build = hooks::SUMMARY_REPORT
            .ok_or_else(|| AppError::internal("the summary report (analytics) is not available"))?;
        Ok(Json(build(
            &reports, &period, start_dt, end_dt, month, year, &lang,
        )?))
    })
    .await
}
