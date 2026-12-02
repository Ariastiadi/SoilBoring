//! Worksheets (catalogue and calculation preview), the sample register, coordinate conversion
//! and Google Earth (KML) export (port of `routers/worksheets.py`).

use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::calcbase::{parse_py_float, py_round};
use crate::error::{blocking, AppError, AppResult};
use crate::records::{self, Record};
use crate::validate::{JsonBody, QueryParams, Validator};
use crate::{calc, entities, geo, hooks, py, sheets};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/worksheets", get(worksheet_catalog))
        .route("/api/worksheets/calc", post(worksheet_calc))
        .route("/api/samples", get(sample_register))
        .route("/api/tools/coordinates", post(convert_coordinates))
        .route("/api/tools/kml", post(points_kml))
        .route("/api/export/kml", get(project_kml))
}

async fn worksheet_catalog(_user: CurrentUser) -> Json<Value> {
    Json(Value::Array(sheets::catalog()))
}

fn always(_: &str, _: &str) -> AppResult<bool> {
    Ok(true)
}

fn no_calculation() -> AppError {
    AppError::http(422, "This worksheet has no calculation")
}

/// Calculates a worksheet without saving it (preview in the form).
async fn worksheet_calc(_user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let kind = v.str_pattern("kind", None, "^(field|lab|cpt)$", |k| {
        matches!(k, "field" | "lab" | "cpt")
    });
    let key = v.str_or("key", "", 0, 60);
    let data = v.dict_or_empty("data");
    v.finish()?;
    blocking(move || {
        let as_422 = |e: AppError| match e {
            AppError::Invalid(msg) => AppError::http(422, msg),
            other => other,
        };
        if kind == "cpt" {
            let entity = entities::get("cpt").ok_or_else(AppError::not_found)?;
            let clean = records::clean(entity, &data, &always).map_err(as_422)?;
            let interpret = calc::lookup("cpt_calc.interpret").ok_or_else(no_calculation)?;
            return interpret(&clean)
                .map(Json)
                .map_err(|e| AppError::http(422, e.0));
        }
        let (entity_name, field, selector) = if kind == "field" {
            ("field_activities", "data", "method")
        } else {
            ("lab_tests", "raw", "test_type")
        };
        let entity = entities::get(entity_name).ok_or_else(AppError::not_found)?;
        let variant_field = entity
            .field(field)
            .ok_or_else(|| AppError::internal(format!("{entity_name}.{field} missing")))?;
        let mut context = Record::new();
        context.insert(selector.into(), json!(key));
        let clean = records::clean_value(
            variant_field,
            &Value::Object(data),
            &variant_field.label,
            &context,
            &always,
        )
        .map_err(as_422)?;
        let clean = match clean {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        match sheets::calculate(&kind, &key, &clean) {
            Ok(Some(out)) => Ok(Json(out)),
            Ok(None) => Err(no_calculation()),
            Err(e) => Err(AppError::http(422, e.0)),
        }
    })
    .await
}

fn float_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => parse_py_float(s).unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

/// `float(x or default)`.
fn float_or(value: Option<&Value>, default: f64) -> f64 {
    match value {
        Some(v) if py::truthy(v) => float_of(Some(v)),
        _ => default,
    }
}

/// Every sample taken in the boreholes, with the laboratory tests asked for or done on it.
async fn sample_register(_user: CurrentUser, query: QueryParams) -> AppResult<Json<Value>> {
    let mut q = Validator::query(&query);
    let project = q.opt_str("project", 200);
    q.finish()?;
    blocking(move || {
        let (Some(load_reports), Some(all_details)) = (hooks::LOAD_REPORTS, hooks::ALL_DETAILS) else {
            return Ok(Json(json!([])));
        };
        let reports: indexmap::IndexMap<String, Record> =
            load_reports()?.into_iter().map(|r| (r.get("BoreholeID").map(py::str_of).unwrap_or_default(), r)).collect();
        let tests = records::list_records("lab_tests")?;
        let mut out: Vec<Value> = Vec::new();
        for (borehole_id, entry) in all_details()? {
            let Some(report) = reports.get(&borehole_id) else { continue };
            if let Some(project) = project.as_deref().filter(|p| !p.is_empty()) {
                let name = report.get("ProjectName").map(|v| py::str_or_empty(Some(v))).unwrap_or_default();
                if py::strip(&name).to_lowercase() != py::strip(project).to_lowercase() {
                    continue;
                }
            }
            let samples = entry.get("samples").and_then(Value::as_array).cloned().unwrap_or_default();
            for s in samples {
                let reference = py::strip(&py::str_or_empty(s.get("ref"))).to_string();
                let mine: Vec<Value> = tests
                    .iter()
                    .filter(|t| {
                        py::str_or_empty(t.get("borehole_id")).to_lowercase() == borehole_id.to_lowercase()
                            && ((!reference.is_empty() && py::str_or_empty(t.get("sample_ref")).to_lowercase() == reference.to_lowercase())
                                || (float_or(t.get("depth_top"), -1.0) - float_or(s.get("top"), 0.0)).abs() < 0.01)
                    })
                    .map(|t| json!({"id": t.get("id"), "test_type": t.get("test_type"), "status": t.get("status")}))
                    .collect();
                out.push(json!({
                    "borehole_id": borehole_id, "project": report.get("ProjectName").cloned().unwrap_or(json!("")),
                    "top": s.get("top"), "base": s.get("base"), "type": s.get("type").cloned().unwrap_or(json!("")),
                    "ref": reference, "remarks": s.get("remarks").cloned().unwrap_or(json!("")), "tests": mine,
                }));
            }
        }
        out.sort_by(|a, b| {
            let ka = (py::str_of(&a["borehole_id"]), float_or(a.get("top"), 0.0));
            let kb = (py::str_of(&b["borehole_id"]), float_or(b.get("top"), 0.0));
            ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
        });
        Ok(Json(Value::Array(out)))
    })
    .await
}

struct CoordRow {
    name: String,
    latitude: Option<f64>,
    longitude: Option<f64>,
    easting: Option<f64>,
    northing: Option<f64>,
    zone: Option<i64>,
    hemisphere: String,
    elevation: Option<f64>,
}

/// Latitude/longitude to UTM, or UTM to latitude/longitude, row by row.
async fn convert_coordinates(_user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let rows = v.objects("rows", 5000, true, |r| CoordRow {
        name: r.str_or("name", "", 0, 80),
        latitude: r.opt_float("latitude"),
        longitude: r.opt_float("longitude"),
        easting: r.opt_float("easting"),
        northing: r.opt_float("northing"),
        zone: r.opt_int("zone"),
        hemisphere: r.str_or("hemisphere", "S", 0, 1),
        elevation: r.opt_float("elevation"),
    });
    v.finish()?;
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let point = if let (Some(lat), Some(lon)) = (row.latitude, row.longitude) {
            Ok((lat, lon))
        } else if let (Some(e), Some(n), Some(zone)) =
            (row.easting, row.northing, row.zone.filter(|z| *z != 0))
        {
            let hemisphere = if row.hemisphere.is_empty() {
                "S"
            } else {
                row.hemisphere.as_str()
            };
            geo::from_utm(e, n, zone, hemisphere)
                .map(|p| (p.latitude, p.longitude))
                .map_err(|e| e.0)
        } else {
            out.push(json!({"name": row.name, "error": "Enter latitude and longitude, or easting, northing and zone"}));
            continue;
        };
        let result = point.and_then(|(lat, lon)| {
            geo::to_utm(lat, lon, None)
                .map(|utm| (lat, lon, utm))
                .map_err(|e| e.0)
        });
        match result {
            Ok((lat, lon, utm)) => {
                let dms = geo::describe(Some(&json!(lat)), Some(&json!(lon)))
                    .and_then(|d| d.get("dms").cloned())
                    .unwrap_or(json!(""));
                let mut item = Map::new();
                item.insert("name".into(), json!(row.name));
                item.insert("latitude".into(), json!(py_round(lat, 8)));
                item.insert("longitude".into(), json!(py_round(lon, 8)));
                item.insert("elevation".into(), crate::calcbase::opt(row.elevation));
                item.insert("dms".into(), dms);
                if let Value::Object(utm) = utm.to_value() {
                    item.extend(utm);
                }
                out.push(Value::Object(item));
            }
            Err(message) => {
                out.push(json!({"name": row.name, "error": format!("Row {}: {message}", i + 1)}))
            }
        }
    }
    Ok(Json(Value::Array(out)))
}

fn kml_response(name: &str, text: String) -> Response {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_ ".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = py::strip(&safe);
    let safe = if safe.is_empty() { "points" } else { safe };
    let mut response = text.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.google-earth.kml+xml"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{safe}.kml\"")) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn points_kml(_user: CurrentUser, body: JsonBody) -> AppResult<Response> {
    let mut v = Validator::body(body)?;
    let name = v.str_or("name", "Points", 0, 120);
    let points = v.objects("points", 5000, true, |p| geo::KmlPoint {
        name: p.str_or("name", "", 0, 80),
        lat: p.float_range("latitude", -90.0, 90.0),
        lon: p.float_range("longitude", -180.0, 180.0),
        elevation: p.opt_float("elevation"),
        folder: p.str_or("folder", "Points", 0, 60),
        description: p.str_or("description", "", 0, 500),
    });
    v.finish()?;
    Ok(kml_response(&name, geo::kml(&name, &points)))
}

/// `float(value) if value not in (None, "") else None` (unreadable values are `None`).
fn f(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => parse_py_float(s),
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn point(
    name: String,
    lat: f64,
    lon: f64,
    elevation: Option<f64>,
    folder: &str,
    description: String,
) -> geo::KmlPoint {
    geo::KmlPoint {
        name,
        lat,
        lon,
        elevation,
        folder: folder.into(),
        description,
    }
}

/// Boreholes, CPT and field points of one project for Google Earth.
async fn project_kml(_user: CurrentUser, query: QueryParams) -> AppResult<Response> {
    let mut q = Validator::query(&query);
    let project_id = q.str("project_id", 1, 40);
    q.finish()?;
    let (name, points) = blocking(move || {
        let project = records::get_record("projects", &project_id).map_err(|e| match e {
            AppError::NotFound => AppError::not_found(),
            other => other,
        })?;
        let name = py::str_or_empty(project.get("name"));
        let mut points: Vec<geo::KmlPoint> = Vec::new();
        if let Some(load_reports) = hooks::LOAD_REPORTS {
            for r in load_reports()? {
                if py::strip(&py::str_or_empty(r.get("ProjectName"))).to_lowercase()
                    != py::strip(&name).to_lowercase()
                {
                    continue;
                }
                if let (Some(lat), Some(lon)) = (f(r.get("Latitude")), f(r.get("Longitude"))) {
                    let depth = py::str_or_empty(r.get("FinalDepth_m"));
                    let depth = if depth.is_empty() {
                        "-".to_string()
                    } else {
                        depth
                    };
                    let id = r.get("BoreholeID").map(py::str_of).unwrap_or_default();
                    points.push(point(
                        id,
                        lat,
                        lon,
                        f(r.get("GroundElevation_mRL")),
                        "Boreholes",
                        format!("Depth {depth} m"),
                    ));
                }
            }
        }
        let present = |r: &Record, k: &str| !matches!(r.get(k), None | Some(Value::Null));
        let pid = json!(project_id);
        for c in records::list_records("cpt")? {
            if c.get("project_id") == Some(&pid)
                && present(&c, "latitude")
                && present(&c, "longitude")
            {
                let depth = py::str_or_empty(c.get("final_depth"));
                let depth = if depth.is_empty() {
                    "-".to_string()
                } else {
                    depth
                };
                points.push(point(
                    c.get("test_id")
                        .map(py::str_of)
                        .unwrap_or_else(|| "None".into()),
                    float_of(c.get("latitude")),
                    float_of(c.get("longitude")),
                    c.get("elevation").and_then(Value::as_f64),
                    "CPT / sondir",
                    format!("Depth {depth} m"),
                ));
            }
        }
        for a in records::list_records("field_activities")? {
            let mine = a.get("project_id") == Some(&pid);
            if mine && present(&a, "latitude") && present(&a, "longitude") {
                points.push(point(
                    a.get("code")
                        .map(py::str_of)
                        .unwrap_or_else(|| "None".into()),
                    float_of(a.get("latitude")),
                    float_of(a.get("longitude")),
                    a.get("elevation").and_then(Value::as_f64),
                    "Field work",
                    py::str_or_empty(a.get("method")),
                ));
            }
            if mine && a.get("method").and_then(Value::as_str) == Some("coordinates") {
                let rows = a
                    .get("data")
                    .and_then(|d| d.get("points"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for row in rows {
                    if let (Some(lat), Some(lon)) =
                        (f(row.get("latitude")), f(row.get("longitude")))
                    {
                        points.push(point(
                            py::str_or_empty(row.get("point")),
                            lat,
                            lon,
                            f(row.get("elevation")),
                            "Field work",
                            py::str_or_empty(row.get("description")),
                        ));
                    }
                }
            }
        }
        Ok((name, points))
    })
    .await?;
    if points.is_empty() {
        return Err(AppError::http(
            422,
            "No points with coordinates in this project",
        ));
    }
    let shown = if name.is_empty() {
        "Project"
    } else {
        name.as_str()
    };
    let file = if name.is_empty() {
        "project"
    } else {
        name.as_str()
    };
    Ok(kml_response(file, geo::kml(shown, &points)))
}
