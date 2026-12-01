//! Weekly and monthly summaries of the borehole logs (port of `routers/summaries.py`).

use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use serde_json::Value;

use crate::analytics::{self, DateFormat, SummaryOptions};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::hooks;
use crate::validate::{QueryParams, Validator};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/summaries", get(summaries))
}

fn parse_date(value: Option<&str>, label: &str) -> AppResult<Option<NaiveDate>> {
    match value {
        None | Some("") => Ok(None),
        Some(text) => analytics::strptime(text, DateFormat::YmdDash)
            .map(Some)
            .ok_or_else(|| AppError::http(400, format!("Invalid {label}; use YYYY-MM-DD"))),
    }
}

async fn summaries(_user: CurrentUser, params: QueryParams) -> AppResult<Json<Value>> {
    let mut v = Validator::query(&params);
    let period = v.literal("period", &["weekly", "monthly"]);
    let start_date = v.opt_str("start_date", usize::MAX);
    let end_date = v.opt_str("end_date", usize::MAX);
    let month = v.opt_int_range("month", 1, 12);
    let year = v.opt_int_range("year", 2000, 2100);
    let lang = v.str_pattern("lang", Some("en"), "^(en|id)$", |s| s == "en" || s == "id");
    v.finish()?;
    blocking(move || {
        let reports = hooks::LOAD_REPORTS
            .ok_or_else(|| AppError::http(503, "Borehole logs are not available"))?(
        )?;
        let start_dt = parse_date(start_date.as_deref(), "start_date")?;
        let end_dt = parse_date(end_date.as_deref(), "end_date")?;
        let given = |x: &Option<String>| x.as_deref().is_some_and(|s| !s.is_empty());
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
        let options = SummaryOptions {
            start_date: start_dt,
            end_date: end_dt,
            month,
            year,
            lang,
        };
        Ok(Json(analytics::build_summary_report(
            &reports, &period, &options,
        )))
    })
    .await
}
