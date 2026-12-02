//! Live views of work coordination (port of `routers/erp_work.py`): my tasks, standard phase tasks
//! of a project, task status by the assignee, the field submission inbox and its steps, a user's
//! field records of one day, the crew roster with man-days, the laboratory work order board and the
//! menu counters. Records themselves are read and saved through /api/records.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::records::{self, Record};
use crate::validate::{JsonBody, QueryParams, Validator};
use crate::{audit, entities, erp_work, py};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/erp/work/summary", get(summary))
        .route("/api/erp/work/overview", get(overview))
        .route("/api/erp/work/my-tasks", get(my_tasks))
        .route("/api/erp/work/tasks", get(tasks))
        .route("/api/erp/work/tasks/{record_id}/status", post(task_status))
        .route(
            "/api/erp/work/projects/{project_id}/standard-tasks",
            get(standard_tasks_preview).post(standard_tasks),
        )
        .route("/api/erp/work/submissions/inbox", get(submission_inbox))
        .route(
            "/api/erp/work/submissions/{record_id}/actions",
            get(submission_actions),
        )
        .route(
            "/api/erp/work/submissions/{record_id}/act",
            post(submission_act),
        )
        .route("/api/erp/work/day-records", get(day_records))
        .route("/api/erp/work/roster", get(roster))
        .route("/api/erp/work/lab/board", get(lab_board))
        .route(
            "/api/erp/work/lab/orders/from-tests",
            post(lab_order_from_tests),
        )
}

fn need(entity: &str, user: &CurrentUser) -> AppResult<()> {
    match entities::get(entity) {
        Some(e) if records::can_read(e, &user.role) => Ok(()),
        _ => Err(AppError::http(403, "Your role cannot open this page")),
    }
}

/// `^[a-f0-9]{16,24}$`, else 404.
fn id(value: &str) -> AppResult<String> {
    if records::is_id(value) {
        Ok(value.to_string())
    } else {
        Err(AppError::not_found())
    }
}

/// `records.NotFound` answered as FastAPI's 404.
fn not_found(err: AppError) -> AppError {
    match err {
        AppError::NotFound => AppError::not_found(),
        other => other,
    }
}

async fn summary(user: CurrentUser) -> AppResult<Json<Value>> {
    blocking(move || Ok(Json(erp_work::summary(&user.role, &user.email, None)?))).await
}

async fn overview(user: CurrentUser) -> AppResult<Json<Value>> {
    if !erp_work::MANAGEMENT.contains(&user.role.as_str()) {
        return Err(AppError::http(403, "Your role cannot open this page"));
    }
    blocking(move || Ok(Json(erp_work::overview(&user.role, &user.email, None)?))).await
}

// --------------------------------------------------------------------------- tasks

async fn my_tasks(user: CurrentUser) -> AppResult<Json<Value>> {
    need("tasks", &user)?;
    blocking(move || Ok(Json(json!(erp_work::my_tasks(&user.email, None)?)))).await
}

/// Tasks with their live overdue flag, optionally of one project (the task board).
async fn tasks(user: CurrentUser, params: QueryParams) -> AppResult<Json<Value>> {
    let mut v = Validator::query(&params);
    let project_id = v.opt_str("project_id", 40);
    v.finish()?;
    need("tasks", &user)?;
    blocking(move || {
        let today = erp_work::today();
        let projects: indexmap::IndexMap<String, Record> = records::list_records("projects")?
            .into_iter()
            .map(|p| (py::str_of(p.get("id").unwrap_or(&Value::Null)), p))
            .collect();
        let entity = entities::get("tasks").ok_or(AppError::NotFound)?;
        let me = user.email.to_lowercase();
        let mut rows: Vec<Record> = Vec::new();
        for t in records::list_records("tasks")? {
            if let Some(pid) = project_id.as_deref().filter(|p| !p.is_empty()) {
                if t.get("project_id") != Some(&json!(pid)) {
                    continue;
                }
            }
            let mut r = erp_work::task_view(&t, today, &projects);
            let can_edit = records::can_write(entity, &user.role, Some(&r), &user.email);
            let can_status = can_edit || py::str_or_empty(r.get("assignee")).to_lowercase() == me;
            r.insert("_can_edit".into(), json!(can_edit));
            r.insert("_can_status".into(), json!(can_status));
            rows.push(r);
        }
        rows.sort_by(erp_work::task_order);
        Ok(Json(json!(rows)))
    })
    .await
}

async fn task_status(
    user: CurrentUser,
    Path(record_id): Path<String>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let status = v.str("status", 2, 20);
    let note = v.str_or("note", "", 0, 300);
    let checklist = v.opt_bool_list("checklist", 40);
    v.finish()?;
    need("tasks", &user)?;
    let record_id = id(&record_id)?;
    blocking(move || {
        let record = erp_work::set_task_status(
            &record_id,
            &status,
            &note,
            checklist.as_deref(),
            &user.role,
            &user.email,
        )
        .map_err(not_found)?;
        let target = match record.get("title") {
            Some(t) if py::truthy(t) => py::str_of(t),
            _ => record_id.clone(),
        };
        audit::record(
            &user.email,
            "tasks.status",
            &target,
            Some(json!({"status": status})),
            false,
        );
        Ok(Json(Value::Object(record)))
    })
    .await
}

/// The phase tasks a project would get, and which it has already.
async fn standard_tasks_preview(
    user: CurrentUser,
    Path(project_id): Path<String>,
) -> AppResult<Json<Value>> {
    need("tasks", &user)?;
    let project_id = id(&project_id)?;
    blocking(move || {
        let project = records::get_record("projects", &project_id).map_err(not_found)?;
        let have: std::collections::HashSet<String> = records::list_records("tasks")?
            .iter()
            .filter(|t| t.get("project_id") == Some(&json!(project_id)))
            .map(|t| py::str_or_empty(t.get("template_key")))
            .collect();
        let plan: Vec<Value> = erp_work::standard_task_plan(&project, None)
            .into_iter()
            .map(|mut p| {
                let exists = have.contains(&py::str_or_empty(p.get("template_key")));
                p.insert("exists".into(), json!(exists));
                Value::Object(p)
            })
            .collect();
        Ok(Json(Value::Array(plan)))
    })
    .await
}

async fn standard_tasks(
    user: CurrentUser,
    Path(project_id): Path<String>,
) -> AppResult<Json<Value>> {
    if !matches!(user.role.as_str(), "admin" | "manager") {
        return Err(AppError::http(403, "Your role cannot change this record"));
    }
    let project_id = id(&project_id)?;
    blocking(move || {
        let project = records::get_record("projects", &project_id).map_err(not_found)?;
        let out = erp_work::create_standard_tasks(&project, &user.email, false)?;
        let target = match project.get("code") {
            Some(c) if py::truthy(c) => py::str_of(c),
            _ => project_id.clone(),
        };
        audit::record(
            &user.email,
            "tasks.standard",
            &target,
            Some(out.clone()),
            false,
        );
        Ok(Json(out))
    })
    .await
}

// --------------------------------------------------------------------------- field submissions

async fn submission_inbox(user: CurrentUser) -> AppResult<Json<Value>> {
    blocking(move || {
        Ok(Json(json!(erp_work::submission_inbox(
            &user.role,
            &user.email
        )?)))
    })
    .await
}

async fn submission_actions(
    user: CurrentUser,
    Path(record_id): Path<String>,
) -> AppResult<Json<Value>> {
    need("field_submissions", &user)?;
    let record_id = id(&record_id)?;
    blocking(move || {
        let entity = entities::get("field_submissions").ok_or(AppError::NotFound)?;
        let record = records::get_record("field_submissions", &record_id).map_err(not_found)?;
        if !records::can_see(entity, &user.role, &record, &user.email) {
            return Err(AppError::not_found());
        }
        Ok(Json(
            json!({"actions": erp_work::submission_allowed(&record, &user.role, &user.email)?}),
        ))
    })
    .await
}

async fn submission_act(
    user: CurrentUser,
    Path(record_id): Path<String>,
    body: JsonBody,
) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let action = v.str("action", 3, 12);
    let note = v.str_or("note", "", 0, 1000);
    v.finish()?;
    need("field_submissions", &user)?;
    let record_id = id(&record_id)?;
    blocking(move || {
        let entity = entities::get("field_submissions").ok_or(AppError::NotFound)?;
        let record =
            match erp_work::submission_act(&record_id, &action, &note, &user.role, &user.email) {
                Ok(r) => r,
                Err(AppError::NotFound) => return Err(AppError::not_found()),
                Err(AppError::Conflict(msg)) => return Err(AppError::http(409, msg)),
                Err(e) => return Err(e),
            };
        let target = match record.get("number") {
            Some(n) if py::truthy(n) => py::str_of(n),
            _ => record_id.clone(),
        };
        audit::record(
            &user.email,
            &format!("field_submissions.{action}"),
            &target,
            (!note.is_empty()).then(|| json!({"note": note})),
            false,
        );
        let mut out = record.clone();
        out.insert(
            "_actions".into(),
            json!(erp_work::submission_allowed(
                &record,
                &user.role,
                &user.email
            )?),
        );
        let can_edit = records::locked_by_workflow(entity, Some(&record), &user.role)?.is_none()
            && records::can_write(entity, &user.role, Some(&record), &user.email);
        out.insert("_can_edit".into(), json!(can_edit));
        Ok(Json(Value::Object(out)))
    })
    .await
}

/// The user's daily reports, worksheets, CPT tests and borehole logs of one day, to put in a package.
async fn day_records(user: CurrentUser, params: QueryParams) -> AppResult<Json<Value>> {
    let mut v = Validator::query(&params);
    let day = v.str("date", 10, 10);
    let project_id = v.str_or("project_id", "", 0, 40);
    v.finish()?;
    if !py::is_iso_date(&day) {
        return Err(AppError::http(422, "date is not a valid date"));
    }
    blocking(move || {
        Ok(Json(erp_work::day_records(
            &day,
            &project_id,
            &user.role,
            &user.email,
        )?))
    })
    .await
}

// --------------------------------------------------------------------------- crew roster

async fn roster(user: CurrentUser, params: QueryParams) -> AppResult<Json<Value>> {
    let mut v = Validator::query(&params);
    let project_id = v.str_or("project_id", "", 0, 40);
    v.finish()?;
    need("crew_deployments", &user)?;
    blocking(move || {
        Ok(Json(erp_work::roster(
            &user.role,
            &user.email,
            &project_id,
            None,
        )?))
    })
    .await
}

// --------------------------------------------------------------------------- laboratory work orders

async fn lab_board(user: CurrentUser) -> AppResult<Json<Value>> {
    need("lab_work_orders", &user)?;
    blocking(move || Ok(Json(erp_work::lab_board(&user.role, &user.email, None)?))).await
}

async fn lab_order_from_tests(
    user: CurrentUser,
    body: JsonBody,
) -> AppResult<(StatusCode, Json<Value>)> {
    let mut v = Validator::body(body)?;
    let test_ids = v.str_list_min("test_ids", 1, 300);
    let priority = v.str_or("priority", "normal", 0, 10);
    let technician = v.str_or("technician", "", 0, 254);
    let agreed_due = v.str_or("agreed_due", "", 0, 10);
    v.finish()?;
    let entity = entities::get("lab_work_orders").ok_or(AppError::NotFound)?;
    if !records::can_write(entity, &user.role, None, &user.email) {
        return Err(AppError::http(403, "Your role cannot change this record"));
    }
    let ids = test_ids
        .iter()
        .map(|t| id(t))
        .collect::<AppResult<Vec<String>>>()?;
    let count = test_ids.len();
    blocking(move || {
        let record = erp_work::create_order_from_tests(
            &ids,
            &priority,
            &technician,
            &agreed_due,
            &user.email,
        )?;
        audit::record(
            &user.email,
            "lab_work_orders.created",
            &py::str_or_empty(record.get("number")),
            Some(json!({"tests": count})),
            false,
        );
        Ok((StatusCode::CREATED, Json(Value::Object(record))))
    })
    .await
}
