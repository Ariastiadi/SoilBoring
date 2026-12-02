//! AGS4 import: check a file (preview) and store it (import); port of `routers/ags_import.py`.

use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::ags_import::{self, Importer, Plan};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::models::{body_object, check_bool, check_literal, check_str, PydErrors};
use crate::validate::JsonBody;

const IMPORT_ROLES: [&str; 3] = ["admin", "manager", "general"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/import/ags/preview", post(preview))
        .route("/api/import/ags", post(import_ags))
}

/// The `AGSFile` body.
struct AgsFile {
    filename: String,
    content: String,
    project_name: String,
    on_duplicate: String,
    include_lab: bool,
}

fn ags_file(data: &Map<String, Value>) -> Result<AgsFile, PydErrors> {
    let mut errs = PydErrors::default();
    let whole = Value::Object(data.clone());
    let text = |errs: &mut PydErrors, name: &str, min: usize, max: usize| match data.get(name) {
        None => Some(String::new()),
        Some(v) => check_str(errs, vec![json!(name)], v, min, max),
    };
    let filename = text(&mut errs, "filename", 0, 200);
    let content = match data.get("content") {
        None => {
            errs.missing(vec![json!("content")], &whole);
            None
        }
        Some(v) => check_str(
            &mut errs,
            vec![json!("content")],
            v,
            1,
            ags_import::MAX_CHARS,
        ),
    };
    let project_name = text(&mut errs, "project_name", 0, 200);
    let on_duplicate = match data.get("on_duplicate") {
        None => Some("skip".to_string()),
        Some(v) => check_literal(
            &mut errs,
            vec![json!("on_duplicate")],
            v,
            &["skip", "overwrite"],
        ),
    };
    let include_lab = match data.get("include_lab") {
        None => Some(true),
        Some(v) => check_bool(&mut errs, vec![json!("include_lab")], v),
    };
    match (filename, content, project_name, on_duplicate, include_lab) {
        (
            Some(filename),
            Some(content),
            Some(project_name),
            Some(on_duplicate),
            Some(include_lab),
        ) if errs.is_empty() => Ok(AgsFile {
            filename,
            content,
            project_name,
            on_duplicate,
            include_lab,
        }),
        _ => Err(errs),
    }
}

fn allowed(user: &CurrentUser) -> AppResult<()> {
    if IMPORT_ROLES.contains(&user.role.as_str()) {
        Ok(())
    } else {
        Err(AppError::http(403, "Your role cannot import borehole logs"))
    }
}

fn plan(file: &AgsFile, user: &Importer) -> AppResult<Plan> {
    ags_import::run(
        &file.content,
        &file.project_name,
        file.include_lab,
        &file.on_duplicate,
        Some(user),
    )?
    .map_err(|e| AppError::http(422, e.0))
}

fn importer(user: &CurrentUser) -> Importer {
    Importer {
        role: user.role.clone(),
        email: user.email.clone(),
    }
}

/// What the file holds and what an import would create, update or skip. Nothing is stored.
async fn preview(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let file = ags_file(&body_object(body)?).map_err(PydErrors::into_http)?;
    allowed(&user)?;
    blocking(move || {
        Ok(Json(ags_import::public_plan(&plan(
            &file,
            &importer(&user),
        )?)))
    })
    .await
}

/// Store the boreholes, depth data and laboratory results of the file.
async fn import_ags(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let file = ags_file(&body_object(body)?).map_err(PydErrors::into_http)?;
    allowed(&user)?;
    blocking(move || {
        let who = importer(&user);
        let plan = plan(&file, &who)?;
        if !plan.can_import {
            return Err(AppError::http(
                409,
                "Nothing to import: every borehole is skipped or has errors",
            ));
        }
        let result = ags_import::apply(&plan, &who, &file.filename)?;
        let mut out = result.as_object().cloned().unwrap_or_default();
        out.insert("preview".into(), ags_import::public_plan(&plan));
        Ok(Json(Value::Object(out)))
    })
    .await
}
