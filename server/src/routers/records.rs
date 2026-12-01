//! Business records: clients, projects, quotations, contracts, field work, laboratory, analyses,
//! reports, invoices and company settings (port of `routers/records.py`).

use axum::extract::Path;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::fields::Entity;
use crate::records::{self, Record};
use crate::validate::{JsonBody, QueryParams, Validator};
use crate::{audit, entities, hooks, py};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/schemas", get(schemas))
        .route(
            "/api/records/{entity_name}",
            get(list_records).post(create_record),
        )
        .route(
            "/api/records/{entity_name}/{record_id}",
            get(get_record).put(update_record).delete(delete_record),
        )
        .route("/api/analyses/run", post(run_analysis))
        .route("/api/files", post(upload_file))
        .route("/api/files/{file_id}", get(download_file))
}

fn entity_or_404(name: &str) -> AppResult<&'static Entity> {
    entities::get(name).ok_or_else(AppError::not_found)
}

fn readable(entity: &Entity, user: &CurrentUser) -> AppResult<()> {
    if !records::can_read(entity, &user.role) {
        return Err(AppError::http(403, "Your role cannot open this page"));
    }
    Ok(())
}

/// Python `==` on JSON values (`1 == 1.0`).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Bool(x), Value::Number(y)) | (Value::Number(y), Value::Bool(x)) => {
            y.as_f64() == Some(f64::from(u8::from(*x)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| py_eq(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => a == b,
    }
}

fn or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(v) if py::truthy(v) => v.clone(),
        _ => json!(""),
    }
}

/// What changed, for the activity log.
fn changes(entity: &Entity, before: &Record, after: &Record) -> Value {
    let mut out = Map::new();
    for f in &entity.fields {
        let (old, new) = (before.get(&f.name), after.get(&f.name));
        let (old_v, new_v) = (
            old.cloned().unwrap_or(Value::Null),
            new.cloned().unwrap_or(Value::Null),
        );
        if ["items", "json", "files"].contains(&f.kind.as_str()) {
            if !py_eq(&old_v, &new_v) {
                out.insert(f.name.clone(), json!("changed"));
            }
        } else if !py_eq(&or_empty(old), &or_empty(new)) {
            out.insert(f.name.clone(), json!([old_v, new_v]));
        }
    }
    Value::Object(out)
}

fn editable(entity: &Entity, role: &str, record: &Record, email: &str) -> AppResult<bool> {
    let may = records::can_write(entity, role, Some(record), email)
        || (entity.workflow && (entity.reviews(role) || entity.approves(role)));
    Ok(may && records::locked_by_workflow(entity, Some(record), role)?.is_none())
}

fn with_edit(entity: &Entity, record: &Record, user: &CurrentUser) -> AppResult<Value> {
    let mut out = records::for_viewer(entity, record, &user.role);
    out.insert(
        "_can_edit".into(),
        json!(editable(entity, &user.role, record, &user.email)?),
    );
    Ok(Value::Object(out))
}

async fn schemas(user: CurrentUser) -> AppResult<Json<Value>> {
    let mut out = entities::public_schema();
    for (name, entity) in entities::all() {
        if let Some(Value::Object(def)) = out.get_mut(name) {
            def.insert(
                "can_read".into(),
                json!(records::can_read(entity, &user.role)),
            );
            def.insert(
                "can_create".into(),
                json!(records::can_write(entity, &user.role, None, &user.email)),
            );
        }
    }
    Ok(Json(Value::Object(out)))
}

async fn list_records(
    user: CurrentUser,
    Path(entity_name): Path<String>,
    query: QueryParams,
) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let project_id = q.opt_str("project_id", 40);
    q.finish()?;
    let entity = entity_or_404(&entity_name)?;
    readable(entity, &user)?;
    blocking(move || {
        let mut items: Vec<Record> = records::list_records(&entity.name)?
            .into_iter()
            .filter(|r| records::can_see(entity, &user.role, r, &user.email))
            .collect();
        if let Some(pid) = project_id.filter(|p| !p.is_empty()) {
            items.retain(|r| r.get("project_id").and_then(Value::as_str) == Some(pid.as_str()));
        }
        let key = entity.sort.trim_start_matches('-');
        let sort_key = |r: &Record| match r.get(key) {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => String::new(),
        };
        if entity.sort.starts_with('-') {
            items.sort_by_key(|r| std::cmp::Reverse(sort_key(r)));
        } else {
            items.sort_by_key(|r| sort_key(r));
        }
        let out: AppResult<Vec<Value>> =
            items.iter().map(|r| with_edit(entity, r, &user)).collect();
        Ok(Json(Value::Array(out?)))
    })
    .await
}

async fn get_record(
    user: CurrentUser,
    Path((entity_name, record_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let entity = entity_or_404(&entity_name)?;
    readable(entity, &user)?;
    blocking(move || {
        let record = match records::get_record(&entity.name, &record_id) {
            Ok(r) => r,
            Err(AppError::NotFound) => return Err(AppError::not_found()),
            Err(e) => return Err(e),
        };
        if !records::can_see(entity, &user.role, &record, &user.email) {
            return Err(AppError::not_found());
        }
        Ok(Json(with_edit(entity, &record, &user)?))
    })
    .await
}

fn store(
    entity: &'static Entity,
    user: &CurrentUser,
    mut data: Record,
    record_id: Option<String>,
) -> AppResult<Value> {
    let role = user.role.as_str();
    let existing = match &record_id {
        Some(id) => match records::get_record(&entity.name, id) {
            Ok(r) => Some(r),
            Err(AppError::NotFound) => return Err(AppError::not_found()),
            Err(e) => return Err(e),
        },
        None if entity.singleton => records::get_singleton(&entity.name)?,
        None => None,
    };
    if let Some(lock) = records::locked_by_workflow(entity, existing.as_ref(), role)? {
        return Err(AppError::http(409, lock));
    }
    let in_flow = existing.as_ref().is_some_and(|e| {
        let state = records::wf_state(e);
        entity.workflow && state != "draft" && state != "returned"
    });
    if !records::can_write(entity, role, existing.as_ref(), &user.email) && !in_flow {
        return Err(AppError::http(403, "Your role cannot change this record"));
    }
    if let Some(e) = &existing {
        if !records::can_see(entity, role, e, &user.email) {
            return Err(AppError::not_found());
        }
        if !["admin", "manager", "finance"].contains(&role) {
            // Private (money) fields the viewer never saw are kept as they are.
            for f in entity.fields.iter().filter(|f| f.private) {
                data.insert(
                    f.name.clone(),
                    e.get(&f.name).cloned().unwrap_or(Value::Null),
                );
            }
        }
    }
    let expected = data
        .shift_remove("expected_updated_at")
        .unwrap_or(Value::Null);
    let mut data: Record = data
        .into_iter()
        .filter(|(k, _)| !k.starts_with('_'))
        .collect();
    if entity.name == "analyses" {
        let kind = match data.get("type") {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => String::new(),
        };
        let inputs = match data.get("inputs") {
            Some(v) if py::truthy(v) => v.clone(),
            _ => json!({}),
        };
        let runner = hooks::ANALYSIS_RUNNER
            .ok_or_else(|| AppError::http(503, "Engineering analyses are not available"))?;
        let results = runner(&kind, &inputs).map_err(|e| AppError::http(422, e))?;
        data.insert("_results".into(), results);
    }
    let results = data.shift_remove("_results");
    let existing_id = existing
        .as_ref()
        .and_then(|e| e.get("id").and_then(Value::as_str).map(str::to_string));
    let expected = if existing.is_some() && !expected.is_null() {
        Some(&expected)
    } else {
        None
    };
    let mut record = records::save(
        &entity.name,
        &data,
        &user.email,
        existing_id.as_deref(),
        expected,
    )?;
    if let Some(results) = results.filter(|r| !r.is_null()) {
        let id = record.get("id").map(py::str_of).unwrap_or_default();
        record = records::attach_results(&entity.name, &id, results)?;
    }
    let action = if existing.is_some() {
        "updated"
    } else {
        "created"
    };
    let target = match record.get(&entity.title) {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => record.get("id").map(py::str_of).unwrap_or_default(),
    };
    audit::record(
        &user.email,
        &format!("{}.{action}", entity.name),
        &target,
        Some(changes(entity, &existing.unwrap_or_default(), &record)),
        false,
    );
    with_edit(entity, &record, user)
}

async fn create_record(
    user: CurrentUser,
    Path(entity_name): Path<String>,
    body: JsonBody,
) -> AppResult<(StatusCode, Json<Value>)> {
    let data = Validator::body_dict(body)?;
    let entity = entity_or_404(&entity_name)?;
    blocking(move || Ok((StatusCode::CREATED, Json(store(entity, &user, data, None)?)))).await
}

async fn update_record(
    user: CurrentUser,
    Path((entity_name, record_id)): Path<(String, String)>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    let data = Validator::body_dict(body)?;
    let entity = entity_or_404(&entity_name)?;
    blocking(move || Ok(Json(store(entity, &user, data, Some(record_id))?))).await
}

async fn delete_record(
    user: CurrentUser,
    Path((entity_name, record_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let entity = entity_or_404(&entity_name)?;
    blocking(move || {
        let existing = match records::get_record(&entity.name, &record_id) {
            Ok(r) => r,
            Err(AppError::NotFound) => return Err(AppError::not_found()),
            Err(e) => return Err(e),
        };
        if !records::can_write(entity, &user.role, Some(&existing), &user.email)
            || !records::can_see(entity, &user.role, &existing, &user.email)
        {
            return Err(AppError::http(403, "Your role cannot change this record"));
        }
        let state = records::wf_state(&existing);
        if entity.workflow && state != "draft" && state != "returned" {
            return Err(AppError::http(
                409,
                "Records in the approval flow cannot be deleted",
            ));
        }
        let removed = records::remove(&entity.name, &record_id)?;
        let target = match removed.get(&entity.title) {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => record_id.clone(),
        };
        audit::record(
            &user.email,
            &format!("{}.deleted", entity.name),
            &target,
            None,
            false,
        );
        Ok(Json(json!({"status": "deleted"})))
    })
    .await
}

/// Calculates an engineering analysis without saving it (preview in the analysis form).
async fn run_analysis(_user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let kind = v.str("type", 1, 40);
    let inputs = v.dict_or_empty("inputs");
    v.finish()?;
    let runner = hooks::ANALYSIS_RUNNER
        .ok_or_else(|| AppError::http(503, "Engineering analyses are not available"))?;
    blocking(move || {
        runner(&kind, &Value::Object(inputs))
            .map(Json)
            .map_err(|e| AppError::http(422, e))
    })
    .await
}

async fn upload_file(user: CurrentUser, body: JsonBody) -> AppResult<(StatusCode, Json<Value>)> {
    let mut v = Validator::body(body)?;
    let name = v.str("name", 1, 200);
    let content_type = v.str("content_type", 3, 120);
    let data = v.str("data_base64", 4, records::MAX_FILE_BYTES * 4 / 3 + 16);
    v.finish()?;
    if !["admin", "manager", "general", "lab", "finance"].contains(&user.role.as_str()) {
        return Err(AppError::http(403, "Your role cannot change this record"));
    }
    blocking(move || {
        let meta =
            records::add_file(&name, &content_type, &data, &user.email).map_err(|e| match e {
                AppError::Invalid(msg) => AppError::http(422, msg),
                other => other,
            })?;
        Ok((StatusCode::CREATED, Json(meta)))
    })
    .await
}

/// `Content-Type` as Starlette writes it (text types get `; charset=utf-8`).
pub fn media_type(kind: &str) -> String {
    if kind.starts_with("text/") && !kind.contains("charset=") {
        format!("{kind}; charset=utf-8")
    } else {
        kind.to_string()
    }
}

async fn download_file(_user: CurrentUser, Path(file_id): Path<String>) -> AppResult<Response> {
    let (meta, data) = blocking(move || records::read_file(&file_id))
        .await?
        .ok_or_else(AppError::not_found)?;
    let name = meta.get("name").map(py::str_of).unwrap_or_default();
    let kind = meta.get("type").map(py::str_of).unwrap_or_default();
    let ascii_name: String = name
        .chars()
        .map(|c| if c.is_ascii() { c } else { '?' })
        .collect::<String>()
        .replace('"', "'")
        .replace('?', "_");
    let disposition = format!(
        "attachment; filename=\"{ascii_name}\"; filename*=UTF-8''{}",
        crate::auth::url_quote(&name)
    );
    let mut response = data.into_response();
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, media_type(&kind)),
        (header::CACHE_CONTROL, "no-store".to_string()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (header::CONTENT_DISPOSITION, disposition),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
    Ok(response)
}
