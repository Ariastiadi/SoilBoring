//! The daily borehole logs (port of `routers/reports.py`).

use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::models::{body_object, strptime, validate_report, PydErrors};
use crate::records::Record;
use crate::validate::JsonBody;
use crate::{audit, details, docstore, py, storage};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/reports", get(list_reports).post(create_report))
        // ":path" so that legacy IDs containing "/" can still be edited and deleted.
        .route("/api/reports/", delete(remove_root).put(edit_root))
        .route(
            "/api/reports/{*borehole_id}",
            delete(remove_report).put(edit_report),
        )
}

/// Admins and managers may change any log; other users only the logs they submitted.
pub fn can_modify(user: &CurrentUser, report: &Record) -> bool {
    if user.role == "admin" || user.role == "manager" {
        return true;
    }
    let owner = py::strip(&py::str_or_empty(report.get("SubmittedBy"))).to_lowercase();
    !owner.is_empty() && owner == py::strip(&user.email).to_lowercase()
}

fn owner_check(user: &CurrentUser, row: &Record, action: &str) -> AppResult<()> {
    if can_modify(user, row) {
        Ok(())
    } else {
        Err(AppError::http(
            403,
            format!("You can only {action} logs you submitted"),
        ))
    }
}

/// `_check_dates`: the merged row must not end before it starts.
fn check_dates(row: &Record) -> AppResult<()> {
    let day = |key: &str| {
        strptime(
            &row.get(key).map(py::str_of).unwrap_or_default(),
            "%Y-%m-%d",
        )
    };
    if let (Some(start), Some(end)) = (day("StartDate"), day("EndDate")) {
        if start > end {
            return Err(AppError::http(422, "StartDate must not be after EndDate"));
        }
    }
    Ok(())
}

fn borehole_id(report: &Record) -> String {
    report.get("BoreholeID").map(py::str_of).unwrap_or_default()
}

async fn create_report(user: CurrentUser, body: JsonBody) -> AppResult<(StatusCode, Json<Value>)> {
    let data = body_object(body)?;
    let report = validate_report(&data, false).map_err(PydErrors::into_http)?;
    let id = borehole_id(&report);
    blocking(move || {
        let saved = docstore::with_lock(storage::DOC, || -> AppResult<bool> {
            if !storage::save_report(&report, Some(&user.email))? {
                return Ok(false);
            }
            // Leftovers of an earlier log with this ID never carry over to the new one.
            details::delete_details(&id)?;
            Ok(true)
        })?;
        if !saved {
            return Err(AppError::http(
                409,
                format!("A borehole with ID '{id}' already exists"),
            ));
        }
        audit::record(&user.email, "log.created", &id, None, false);
        Ok((StatusCode::CREATED, Json(json!({"status": "ok"}))))
    })
    .await
}

async fn list_reports(_user: CurrentUser) -> AppResult<Json<Vec<Record>>> {
    Ok(Json(blocking(storage::load_reports).await?))
}

async fn remove(user: CurrentUser, wanted: String) -> AppResult<Json<Value>> {
    blocking(move || {
        // One locked step: the log and its depth data/photos go together (or not at all).
        let removed = docstore::with_lock(storage::DOC, || -> AppResult<Option<Record>> {
            let removed = storage::delete_report(&wanted, |row| owner_check(&user, row, "delete"))?;
            if let Some(row) = &removed {
                details::delete_details(&borehole_id(row))?;
            }
            Ok(removed)
        })?;
        let removed = removed.ok_or_else(|| AppError::http(404, "Report not found"))?;
        audit::record(
            &user.email,
            "log.deleted",
            &borehole_id(&removed),
            None,
            false,
        );
        Ok(Json(json!({"status": "deleted"})))
    })
    .await
}

async fn remove_report(user: CurrentUser, Path(wanted): Path<String>) -> AppResult<Json<Value>> {
    remove(user, wanted).await
}

async fn remove_root(user: CurrentUser) -> AppResult<Json<Value>> {
    remove(user, String::new()).await
}

async fn edit(user: CurrentUser, wanted: String, body: JsonBody) -> AppResult<Json<Value>> {
    let data = body_object(body)?;
    let updates = validate_report(&data, true).map_err(PydErrors::into_http)?;
    blocking(move || {
        let result = storage::update_report(
            &wanted,
            &updates,
            |row| owner_check(&user, row, "edit"),
            check_dates,
        )?;
        let (before, after) = result.ok_or_else(|| AppError::http(404, "Report not found"))?;
        let changed = audit::diff(&before, &after, None);
        if !changed.is_empty() {
            audit::record(
                &user.email,
                "log.updated",
                &borehole_id(&after),
                Some(Value::Object(changed)),
                false,
            );
        }
        Ok(Json(json!({"status": "updated"})))
    })
    .await
}

async fn edit_report(
    user: CurrentUser,
    Path(wanted): Path<String>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    edit(user, wanted, body).await
}

async fn edit_root(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    edit(user, String::new(), body).await
}
