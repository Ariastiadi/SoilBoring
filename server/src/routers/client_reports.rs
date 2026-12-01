//! Client reports: templates, the report content for the print, the public seal check
//! (`/api/verify/...`, no sign-in) and the client portal (`/api/client/...`, client accounts)
//! (port of `routers/client_reports.py`).
//!
//! Client accounts reach only the `/api/client/` paths: every other signed-in route refuses them
//! in [`crate::auth::current_user`] (default deny). The portal routes here refuse staff.

use axum::extract::Path;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::client_reports;
use crate::error::{blocking, AppError, AppResult};
use crate::records::{self, Record};
use crate::{entities, py, report_templates, seals};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/client-reports/templates", get(templates))
        .route(
            "/api/client-reports/{report_id}/content",
            get(report_content),
        )
        .route(
            "/api/client-reports/{report_id}/annex-candidates",
            get(annex_candidates),
        )
        .route(
            "/api/client-reports/annex-candidates/{project_id}",
            get(annex_candidates_for_project),
        )
        .route("/api/verify/{token}", get(verify))
        .route("/api/client/overview", get(client_overview))
        .route("/api/client/reports/{report_id}", get(client_report))
        .route("/api/client/boreholes/", get(client_borehole_empty))
        .route("/api/client/boreholes/{*borehole_id}", get(client_borehole))
        .route("/api/client/projects/{project_id}/lab", get(client_lab))
}

fn can_read_reports(user: &CurrentUser) -> AppResult<()> {
    let entity = entities::get("project_reports").ok_or_else(AppError::not_found)?;
    if !records::can_read(entity, &user.role) {
        return Err(AppError::http(403, "Your role cannot open this page"));
    }
    Ok(())
}

/// A report the signed-in staff member may open.
fn staff_report(report_id: &str, user: &CurrentUser) -> AppResult<Record> {
    let entity = entities::get("project_reports").ok_or_else(AppError::not_found)?;
    can_read_reports(user)?;
    let report = records::get_record("project_reports", report_id)?;
    if !records::can_see(entity, &user.role, &report, &user.email) {
        return Err(AppError::not_found());
    }
    Ok(report)
}

/// Section outline of each project type, and the annex kinds.
async fn templates(user: CurrentUser) -> AppResult<Json<Value>> {
    can_read_reports(&user)?;
    let templates: Vec<Value> = report_templates::TEMPLATES
        .iter()
        .map(|(key, label, _)| json!({"key": key, "label": label, "sections": report_templates::outline(key)}))
        .collect();
    let annex_kinds: Vec<Value> = report_templates::ANNEX_KINDS
        .iter()
        .map(|(k, l)| json!([k, l]))
        .collect();
    Ok(Json(
        json!({"templates": templates, "annex_kinds": annex_kinds}),
    ))
}

/// What the report prints: frozen at issue for an approved report, live data otherwise.
async fn report_content(
    user: CurrentUser,
    Path(report_id): Path<String>,
) -> AppResult<Json<Value>> {
    blocking(move || {
        let report = staff_report(&report_id, &user)?;
        client_reports::report_view(&report).map(Json)
    })
    .await
}

/// Records and files of the report's project that can be listed as annexes.
async fn annex_candidates(
    user: CurrentUser,
    Path(report_id): Path<String>,
) -> AppResult<Json<Value>> {
    blocking(move || {
        let report = staff_report(&report_id, &user)?;
        let project_id = py::str_or_empty(report.get("project_id"));
        candidates(&project_id, &report).map(Json)
    })
    .await
}

async fn annex_candidates_for_project(
    user: CurrentUser,
    Path(project_id): Path<String>,
) -> AppResult<Json<Value>> {
    blocking(move || {
        // FastAPI matched "/client-reports/{report_id}/content" (and ".../annex-candidates")
        // first, with the report id "annex-candidates", which is never found.
        if project_id == "content" || project_id == "annex-candidates" {
            staff_report("annex-candidates", &user)?;
        }
        can_read_reports(&user)?;
        candidates(&project_id, &Record::new()).map(Json)
    })
    .await
}

fn candidate(kind: &str, name: Value, reference: Value, detail: Value) -> Value {
    json!({"kind": kind, "name": name, "detail": detail, "ref": reference})
}

fn candidates(project_id: &str, report: &Record) -> AppResult<Value> {
    let project = match records::get_record("projects", project_id) {
        Ok(p) => p,
        Err(AppError::NotFound) => return Ok(json!([])),
        Err(e) => return Err(e),
    };
    let data = client_reports::project_data(&project)?;
    let list = |key: &str| data[key].as_array().cloned().unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    let empty = || json!("");
    for b in list("boreholes") {
        out.push(candidate(
            "borehole_log",
            b["id"].clone(),
            b["id"].clone(),
            empty(),
        ));
    }
    for b in list("boreholes") {
        if py::truthy(&b["photos"]) {
            let name = format!("{} ({})", py::str_of(&b["id"]), py::str_of(&b["photos"]));
            out.push(candidate("photos", json!(name), b["id"].clone(), empty()));
        }
    }
    for c in list("cpt") {
        out.push(candidate(
            "cpt_plot",
            c["test_id"].clone(),
            c["id"].clone(),
            empty(),
        ));
    }
    for f in list("field") {
        out.push(candidate(
            "field_sheet",
            f["code"].clone(),
            f["id"].clone(),
            f["method_label"].clone(),
        ));
    }
    let lab = list("lab");
    for x in &lab {
        let name = format!(
            "{} {}",
            py::str_of(&x["borehole_id"]),
            py::str_of(&x["sample_ref"])
        );
        out.push(candidate(
            "lab_sheet",
            json!(name),
            x["id"].clone(),
            x["test_label"].clone(),
        ));
    }
    // Calibration certificates of the equipment used in the project's laboratory tests.
    let lab_ids: Vec<&Value> = lab.iter().map(|x| &x["id"]).collect();
    let mut used: Vec<Value> = Vec::new();
    for t in records::list_records("lab_tests")? {
        if !lab_ids.contains(&t.get("id").unwrap_or(&Value::Null)) {
            continue;
        }
        for row in t
            .get("equipment_used")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            used.push(row.get("equipment_id").cloned().unwrap_or(Value::Null));
        }
    }
    for eq in records::list_records("equipment")? {
        let id = eq.get("id").cloned().unwrap_or(Value::Null);
        if used.contains(&id) {
            let name: Vec<String> = ["code", "name", "calibration_cert"]
                .iter()
                .filter_map(|k| eq.get(*k).filter(|v| py::truthy(v)).map(py::str_of))
                .collect();
            out.push(candidate("calibration", json!(name.join(" ")), id, empty()));
        }
    }
    let files = |r: &Record| -> Vec<Value> {
        r.get("files")
            .filter(|v| py::truthy(v))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let field = |f: &Value, k: &str| f.get(k).cloned().unwrap_or_else(|| json!(""));
    for f in files(report) {
        let kind = if f
            .get("type")
            .map(py::str_of)
            .unwrap_or_default()
            .starts_with("image/")
        {
            "photos"
        } else {
            "other"
        };
        out.push(candidate(kind, field(&f, "name"), field(&f, "id"), empty()));
    }
    for f in files(&project) {
        out.push(candidate(
            "other",
            field(&f, "name"),
            field(&f, "id"),
            empty(),
        ));
    }
    Ok(Value::Array(out))
}

// --------------------------------------------------------------------------- public seal check

/// Kind, number and title, project, issuer, date and status of a sealed document; nothing else.
/// No sign-in.
async fn verify(Path(token): Path<String>) -> AppResult<Json<Value>> {
    let missing = || AppError::http(404, "No document with this code");
    if py::len(&token) > 80 {
        return Err(missing());
    }
    blocking(move || match seals::lookup(&token)? {
        Some(seal) => seals::public_view(&seal).map(Json),
        None => Err(missing()),
    })
    .await
}

// --------------------------------------------------------------------------- client portal

/// The client ids of a client account; staff are refused.
fn client_ids(user: &CurrentUser) -> AppResult<Vec<Value>> {
    if user.role != "client" {
        return Err(AppError::http(
            403,
            "Only client accounts use the client portal",
        ));
    }
    Ok(user.client_ids.clone())
}

async fn client_overview(user: CurrentUser) -> AppResult<Json<Value>> {
    let ids = client_ids(&user)?;
    blocking(move || client_reports::client_overview(&ids).map(Json)).await
}

async fn client_report(user: CurrentUser, Path(report_id): Path<String>) -> AppResult<Json<Value>> {
    let ids = client_ids(&user)?;
    blocking(move || {
        client_reports::client_report(&ids, &report_id)?
            .map(Json)
            .ok_or_else(AppError::not_found)
    })
    .await
}

async fn client_borehole(
    user: CurrentUser,
    Path(borehole_id): Path<String>,
) -> AppResult<Json<Value>> {
    let ids = client_ids(&user)?;
    blocking(move || {
        client_reports::client_borehole(&ids, &borehole_id)?
            .map(Json)
            .ok_or_else(AppError::not_found)
    })
    .await
}

/// `{borehole_id:path}` also matches an empty id.
async fn client_borehole_empty(user: CurrentUser) -> AppResult<Json<Value>> {
    let ids = client_ids(&user)?;
    blocking(move || {
        client_reports::client_borehole(&ids, "")?
            .map(Json)
            .ok_or_else(AppError::not_found)
    })
    .await
}

async fn client_lab(user: CurrentUser, Path(project_id): Path<String>) -> AppResult<Json<Value>> {
    let ids = client_ids(&user)?;
    blocking(move || {
        client_reports::client_lab(&ids, &project_id)?
            .map(|items| Json(Value::Array(items)))
            .ok_or_else(AppError::not_found)
    })
    .await
}
