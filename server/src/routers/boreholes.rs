//! Depth data and photos of a borehole (port of `routers/boreholes.py`; its `/api/audit` route
//! is served by `routers/audit.rs`).

use axum::extract::Path;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::models::{body_object, PydErrors};
use crate::records::Record;
use crate::routers::records::{media_type, py_eq};
use crate::routers::reports::can_modify;
use crate::validate::JsonBody;
use crate::{audit, details, docstore, py, storage};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/depth-overview", get(depth_overview))
        .route("/api/details/", get(read_root).put(write_root))
        .route(
            "/api/details/{*borehole_id}",
            get(read_details).put(write_details),
        )
        .route("/api/photos", post(upload_photo))
        .route(
            "/api/photos/{photo_id}",
            get(get_photo).delete(remove_photo),
        )
}

fn report_or_404(borehole_id: &str) -> AppResult<Record> {
    storage::get_report(borehole_id)?.ok_or_else(|| AppError::http(404, "Report not found"))
}

fn require_edit(user: &CurrentUser, report: &Record) -> AppResult<()> {
    if can_modify(user, report) {
        Ok(())
    } else {
        Err(AppError::http(403, "You can only edit logs you submitted"))
    }
}

fn borehole_id(report: &Record) -> String {
    report.get("BoreholeID").map(py::str_of).unwrap_or_default()
}

/// `{"borehole_id": ..., **details}`.
fn with_id(id: &str, data: Record) -> Value {
    let mut out = Map::new();
    out.insert("borehole_id".into(), json!(id));
    out.extend(data);
    Value::Object(out)
}

fn list<'a>(entry: &'a Value, key: &str) -> &'a [Value] {
    entry
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Compact depth data of every borehole, for the strata strips in the borehole list.
async fn depth_overview(_user: CurrentUser) -> AppResult<Json<Value>> {
    let all = blocking(details::all_details).await?;
    let mut out = Map::new();
    for (id, entry) in all {
        let layers: Vec<Value> = list(&entry, "layers")
            .iter()
            .map(|l| {
                json!({"top": l.get("top").cloned().unwrap_or(Value::Null),
                       "base": l.get("base").cloned().unwrap_or(Value::Null),
                       "uscs": l.get("uscs").cloned().unwrap_or(json!(""))})
            })
            .collect();
        let spt: Vec<Value> = list(&entry, "spt")
            .iter()
            .map(|t| {
                json!({"depth": t.get("depth").cloned().unwrap_or(Value::Null),
                       "n": t.get("n").cloned().unwrap_or(Value::Null)})
            })
            .collect();
        out.insert(
            id,
            json!({
                "layers": layers,
                "spt": spt,
                "samples": list(&entry, "samples").len(),
                "core": list(&entry, "core").len(),
                "photos": list(&entry, "photos").len(),
            }),
        );
    }
    Ok(Json(Value::Object(out)))
}

async fn read(wanted: String) -> AppResult<Json<Value>> {
    blocking(move || {
        let report = report_or_404(&wanted)?;
        let id = borehole_id(&report);
        Ok(Json(with_id(&id, details::get_details(&id)?)))
    })
    .await
}

async fn read_details(_user: CurrentUser, Path(wanted): Path<String>) -> AppResult<Json<Value>> {
    read(wanted).await
}

async fn read_root(_user: CurrentUser) -> AppResult<Json<Value>> {
    read(String::new()).await
}

async fn write(user: CurrentUser, wanted: String, body: JsonBody) -> AppResult<Json<Value>> {
    let data = body_object(body)?;
    let payload = details::details_in(&data).map_err(PydErrors::into_http)?;
    blocking(move || {
        // Under the reports lock (always reports -> details), so a log deleted at the same
        // moment cannot leave its depth data behind for a later log with the same ID.
        let (id, before, after) = docstore::with_lock(storage::DOC, || -> AppResult<_> {
            let report = report_or_404(&wanted)?;
            require_edit(&user, &report)?;
            let id = borehole_id(&report);
            let (before, after) = details::save_details(&id, &payload, &user.email)?;
            Ok((id, before, after))
        })?;
        let mut counts = Map::new();
        for key in ["layers", "spt", "samples", "core"] {
            let (b, a) = (&before[key], &after[key]);
            if !py_eq(b, a) {
                let len = |v: &Value| v.as_array().map_or(0, Vec::len);
                counts.insert(key.into(), json!([len(b), len(a)]));
            }
        }
        if !counts.is_empty() {
            audit::record(
                &user.email,
                "depth_data.updated",
                &id,
                Some(Value::Object(counts)),
                false,
            );
        }
        Ok(Json(with_id(&id, after)))
    })
    .await
}

async fn write_details(
    user: CurrentUser,
    Path(wanted): Path<String>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    write(user, wanted, body).await
}

async fn write_root(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    write(user, String::new(), body).await
}

async fn upload_photo(user: CurrentUser, body: JsonBody) -> AppResult<(StatusCode, Json<Record>)> {
    let data = body_object(body)?;
    let photo = details::photo_upload(&data).map_err(PydErrors::into_http)?;
    // Size and type checks before any lock is taken.
    photo.decoded().map_err(|e| AppError::http(422, e))?;
    blocking(move || {
        let (id, meta) = docstore::with_lock(storage::DOC, || -> AppResult<_> {
            let report = report_or_404(&photo.borehole_id)?;
            require_edit(&user, &report)?;
            let id = borehole_id(&report);
            let meta = details::add_photo(&id, &photo, &user.email)?;
            Ok((id, meta))
        })?;
        let caption = meta.get("caption").cloned().unwrap_or(Value::Null);
        audit::record(
            &user.email,
            "photo.added",
            &id,
            Some(json!({"caption": [null, caption]})),
            false,
        );
        Ok((StatusCode::CREATED, Json(meta)))
    })
    .await
}

async fn get_photo(_user: CurrentUser, Path(photo_id): Path<String>) -> AppResult<Response> {
    let found = blocking(move || {
        if details::find_photo(&photo_id)?.is_none() {
            return Ok(None);
        }
        details::read_photo(&photo_id)
    })
    .await?;
    let (content_type, data) = found.ok_or_else(|| AppError::http(404, "Photo not found"))?;
    let mut response = data.into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&media_type(&content_type)) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    // Not kept in the browser cache: field tablets are often shared.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn remove_photo(user: CurrentUser, Path(photo_id): Path<String>) -> AppResult<Json<Value>> {
    blocking(move || {
        let (id, meta) = details::find_photo(&photo_id)?
            .ok_or_else(|| AppError::http(404, "Photo not found"))?;
        docstore::with_lock(storage::DOC, || -> AppResult<()> {
            require_edit(&user, &report_or_404(&id)?)?;
            details::delete_photo(&photo_id)?;
            Ok(())
        })?;
        let caption = meta.get("caption").cloned().unwrap_or(Value::Null);
        audit::record(
            &user.email,
            "photo.deleted",
            &id,
            Some(json!({"caption": [caption, null]})),
            false,
        );
        Ok(Json(json!({"status": "deleted"})))
    })
    .await
}
