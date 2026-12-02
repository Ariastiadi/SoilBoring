//! Approval steps and the approvals inbox (port of `routers/workflow.py`).

use axum::extract::Path;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{JsonBody, Validator};
use crate::{audit, entities, py, records, workflow};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/records/{entity_name}/{record_id}/workflow",
            get(actions).post(step),
        )
        .route("/api/approvals", get(approvals))
}

async fn step(
    user: CurrentUser,
    Path((entity_name, record_id)): Path<(String, String)>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let action = v.str("action", 3, 12);
    let note = v.str_or("note", "", 0, 1000);
    v.finish()?;
    let entity = entities::get(&entity_name)
        .filter(|e| records::can_read(e, &user.role))
        .ok_or_else(AppError::not_found)?;
    blocking(move || {
        let record = match workflow::act(
            &entity.name,
            &record_id,
            &action,
            &note,
            &user.role,
            &user.email,
        ) {
            Ok(r) => r,
            Err(AppError::NotFound) => return Err(AppError::not_found()),
            Err(AppError::Conflict(msg)) => return Err(AppError::http(409, msg)),
            Err(e) => return Err(e),
        };
        let target = match record.get(&entity.title) {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => record_id.clone(),
        };
        let changes = (!note.is_empty()).then(|| json!({"note": note}));
        audit::record(
            &user.email,
            &format!("{}.{action}", entity.name),
            &target,
            changes,
            false,
        );
        let mut out = records::for_viewer(entity, &record, &user.role);
        let can_edit = records::locked_by_workflow(entity, Some(&record), &user.role)?.is_none()
            && records::can_write(entity, &user.role, Some(&record), &user.email);
        out.insert("_can_edit".into(), json!(can_edit));
        out.insert(
            "_actions".into(),
            json!(workflow::allowed(entity, &record, &user.role, &user.email)?),
        );
        Ok(Json(Value::Object(out)))
    })
    .await
}

async fn actions(
    user: CurrentUser,
    Path((entity_name, record_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let entity = entities::get(&entity_name)
        .filter(|e| records::can_read(e, &user.role))
        .ok_or_else(AppError::not_found)?;
    blocking(move || {
        let record = records::get_record(&entity.name, &record_id).map_err(|e| match e {
            AppError::NotFound => AppError::not_found(),
            other => other,
        })?;
        if !records::can_see(entity, &user.role, &record, &user.email) {
            return Err(AppError::not_found());
        }
        Ok(Json(
            json!({"actions": workflow::allowed(entity, &record, &user.role, &user.email)?}),
        ))
    })
    .await
}

async fn approvals(user: CurrentUser) -> AppResult<Json<Value>> {
    blocking(move || {
        Ok(Json(Value::Array(workflow::inbox(
            &user.role,
            &user.email,
        )?)))
    })
    .await
}
