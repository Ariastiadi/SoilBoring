//! Client reports (`project_reports`): the template outline, versions, the report content
//! assembled from the project's data, issue with an integrity seal on approval, the seal of
//! authorised laboratory results, and what a client account may see of its own projects (port of
//! `client_reports.py` and the hooks of `entities_report.py`).
//!
//! The content of a report (the "bundle") is assembled here on the server, so the print, the
//! client portal and the seal all use the same data: at approval it is frozen into the seal (see
//! [`crate::seals`]) and the client sees exactly what was issued.
//!
//! The content must be the one the Python server builds (same values, and ints where Python has
//! ints), so that a report issued by either server is not reported as "changed since issue" by
//! the other.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::calcbase::{num, py_round, py_sum};
use crate::error::{AppError, AppResult};
use crate::records::{self, Record};
use crate::routers::records::py_eq;
use crate::seals::{self, Meta};
use crate::{config, entities, hooks, py, report_templates, sheets};

pub const REPORT_TYPE: &str = "Soil investigation report";
pub const LAB_TYPE: &str = "Laboratory test result";
const UNDISTURBED: [&str; 3] = ["U", "UT", "TW"];

pub const BOREHOLE_FIELDS: [&str; 21] = [
    "BoreholeID",
    "ProjectName",
    "SiteName",
    "Latitude",
    "Longitude",
    "GroundElevation_mRL",
    "StartDate",
    "EndDate",
    "DrillingMethod",
    "DrillRig",
    "CoreSize",
    "BoreholeDiameter_mm",
    "FinalDepth_m",
    "CasingInstalled_mm",
    "GroundwaterDepth_m",
    "GroundwaterEncountered",
    "SoilDescription",
    "USCS_Class",
    "Avg_SPT_N60",
    "Contractor",
    "LoggingGeologist",
];

// --------------------------------------------------------------------------- small helpers

static NULL: Value = Value::Null;

/// `d.get(key)` (`None` when missing).
fn g<'a>(d: &'a Map<String, Value>, key: &str) -> &'a Value {
    d.get(key).unwrap_or(&NULL)
}

/// `d.get(key, "")`.
fn gs(d: &Map<String, Value>, key: &str) -> Value {
    d.get(key).cloned().unwrap_or_else(|| json!(""))
}

/// `d.get(key) or default`.
fn g_or(d: &Map<String, Value>, key: &str, default: Value) -> Value {
    match d.get(key) {
        Some(v) if py::truthy(v) => v.clone(),
        _ => default,
    }
}

/// `str(d.get(key))` (`"None"` when missing).
fn str_get(d: &Map<String, Value>, key: &str) -> String {
    py::str_of(g(d, key))
}

/// `str(d.get(key, ""))` (`""` when missing).
fn str_gs(d: &Map<String, Value>, key: &str) -> String {
    d.get(key).map(py::str_of).unwrap_or_default()
}

/// `str(d.get(key) or "")`.
fn str_or(d: &Map<String, Value>, key: &str) -> String {
    py::str_or_empty(d.get(key))
}

fn obj(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// The objects of a list value (`x or []`); anything else is no rows.
fn rows(value: &Value) -> Vec<&Map<String, Value>> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn list_len(value: &Value) -> usize {
    value.as_array().map_or(0, Vec::len)
}

fn opt_float(x: Option<f64>) -> Value {
    x.map_or(Value::Null, Value::from)
}

/// `_num`: a number from a form value, `None` for empty, unparsable or non-finite.
fn number(value: &Value) -> Option<f64> {
    num(Some(value))
}

/// `int(value or 1)`.
fn int_or_one(value: &Value) -> i64 {
    if !py::truthy(value) {
        return 1;
    }
    match value {
        Value::Bool(_) => 1,
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|x| x.trunc() as i64))
            .unwrap_or(1),
        Value::String(s) => py::strip(s).replace('_', "").parse().unwrap_or(1),
        _ => 1,
    }
}

fn same(a: &Value, b: &Value) -> bool {
    py::strip(&py::str_or_empty(Some(a))).to_lowercase()
        == py::strip(&py::str_or_empty(Some(b))).to_lowercase()
}

/// A record, or an empty one when the id is empty or not found.
fn get(entity: &str, record_id: &str) -> AppResult<Record> {
    if record_id.is_empty() {
        return Ok(Record::new());
    }
    match records::get_record(entity, record_id) {
        Err(AppError::NotFound) => Ok(Record::new()),
        other => other,
    }
}

/// `_label(options, value)`: the label of an option, or `str(value or "")`.
fn label(options: &[Value], value: &Value) -> String {
    for option in options {
        if let Some(parts) = option.as_array() {
            if parts.first().is_some_and(|k| py_eq(k, value)) {
                return parts
                    .get(1)
                    .map(py::str_of)
                    .unwrap_or_else(|| "None".into());
            }
        }
    }
    py::str_or_empty(Some(value))
}

fn entity_options(entity: &str, field: &str) -> &'static [Value] {
    entities::get(entity)
        .and_then(|e| e.field(field))
        .and_then(|f| f.options.as_deref())
        .unwrap_or(&[])
}

pub fn gw_encountered(row: &Record) -> bool {
    let text = py::str_or_empty(row.get("GroundwaterEncountered"));
    matches!(
        py::strip(&text).to_lowercase().as_str(),
        "true" | "yes" | "1"
    )
}

// --------------------------------------------------------------------------- services

fn load_reports() -> AppResult<Vec<Record>> {
    match hooks::LOAD_REPORTS {
        Some(load) => load(),
        None => Ok(Vec::new()),
    }
}

fn all_details() -> AppResult<Record> {
    match hooks::ALL_DETAILS {
        Some(all) => all(),
        None => Ok(Record::new()),
    }
}

fn get_report(borehole_id: &str) -> AppResult<Option<Record>> {
    match hooks::GET_REPORT {
        Some(get) => get(borehole_id),
        None => Ok(None),
    }
}

/// `details.get_details(borehole_id)`: the public depth data, empty lists when there is none.
fn get_details(borehole_id: &str) -> AppResult<Map<String, Value>> {
    let mut out: Map<String, Value> = ["layers", "spt", "samples", "core", "photos"]
        .iter()
        .map(|k| (k.to_string(), json!([])))
        .collect();
    if let Some(Value::Object(entry)) = all_details()?.get(borehole_id) {
        for (k, v) in entry {
            out.insert(k.clone(), v.clone());
        }
    }
    Ok(out)
}

// --------------------------------------------------------------------------- the project's data

/// Borehole logs whose Project is the project's name.
pub fn project_logs(project: &Record, rows: Option<&[Record]>) -> AppResult<Vec<Record>> {
    if !py::truthy(g(project, "name")) {
        return Ok(Vec::new());
    }
    let loaded;
    let rows = match rows {
        Some(rows) => rows,
        None => {
            loaded = load_reports()?;
            &loaded
        }
    };
    Ok(rows
        .iter()
        .filter(|r| same(g(r, "ProjectName"), g(project, "name")))
        .cloned()
        .collect())
}

/// Logs sorted by `str(BoreholeID)`.
fn sorted_logs(mut logs: Vec<Record>) -> Vec<Record> {
    logs.sort_by_key(|r| str_get(r, "BoreholeID"));
    logs
}

pub fn borehole_data(row: &Record, det: Option<&Value>) -> Value {
    let empty = Map::new();
    let det = det.and_then(obj).unwrap_or(&empty);
    let gw = gw_encountered(row);
    let layers: Vec<Value> = rows(g(det, "layers"))
        .into_iter()
        .map(|x| json!({"top": g(x, "top"), "base": g(x, "base"), "uscs": gs(x, "uscs"), "description": gs(x, "description")}))
        .collect();
    let spt: Vec<Value> = rows(g(det, "spt"))
        .into_iter()
        .map(|x| {
            json!({"depth": g(x, "depth"), "n": g(x, "n"), "reported": gs(x, "reported"),
                   "refusal": str_gs(x, "reported").contains('/')})
        })
        .collect();
    let samples: Vec<Value> = rows(g(det, "samples"))
        .into_iter()
        .map(|x| json!({"top": g(x, "top"), "base": g(x, "base"), "type": gs(x, "type"), "ref": gs(x, "ref")}))
        .collect();
    json!({
        "id": gs(row, "BoreholeID"), "site": gs(row, "SiteName"), "start": gs(row, "StartDate"),
        "end": gs(row, "EndDate"), "method": gs(row, "DrillingMethod"),
        "final_depth": opt_float(number(g(row, "FinalDepth_m"))),
        "gw_encountered": gw,
        "gw_depth": if gw { opt_float(number(g(row, "GroundwaterDepth_m"))) } else { Value::Null },
        "latitude": opt_float(number(g(row, "Latitude"))), "longitude": opt_float(number(g(row, "Longitude"))),
        "elevation": opt_float(number(g(row, "GroundElevation_mRL"))), "uscs": gs(row, "USCS_Class"),
        "avg_n": opt_float(number(g(row, "Avg_SPT_N60"))), "description": gs(row, "SoilDescription"),
        "layers": layers,
        "spt": spt,
        "samples": samples,
        "core_runs": if py::truthy(g(det, "core")) { list_len(g(det, "core")) } else { 0 },
        "photos": if py::truthy(g(det, "photos")) { list_len(g(det, "photos")) } else { 0 },
    })
}

/// The filled-in result values of a laboratory test, labelled.
pub fn lab_values(test: &Record) -> Vec<Value> {
    let empty = Map::new();
    let results = match g(test, "results") {
        Value::Object(map) => map,
        _ => &empty,
    };
    let specs = sheets::lab_results()
        .get(&str_or(test, "test_type"))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut out = Vec::new();
    for f in specs {
        let name = f.get("name").map(py::str_of).unwrap_or_default();
        let value = results.get(&name).unwrap_or(&NULL);
        let blank = match value {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
        if !blank {
            out.push(json!({"key": name, "label": f.get("label").cloned().unwrap_or(Value::Null), "value": value}));
        }
    }
    out
}

pub fn lab_item(test: &Record) -> Value {
    let seal_code = if py::truthy(g(test, "seal_code")) {
        seals::format_code(&str_or(test, "seal_code"))
    } else {
        String::new()
    };
    json!({
        "id": gs(test, "id"), "borehole_id": gs(test, "borehole_id"), "sample_ref": gs(test, "sample_ref"),
        "depth_top": g(test, "depth_top"), "depth_base": g(test, "depth_base"), "test_type": gs(test, "test_type"),
        "test_label": label(entity_options("lab_tests", "test_type"), g(test, "test_type")),
        "standard": gs(test, "standard"),
        "tested": gs(test, "tested"), "values": lab_values(test), "summary": gs(test, "summary"),
        "authorised": py::truthy(g(test, "authorised")), "authorised_at": gs(test, "authorised_at"),
        "seal_code": seal_code,
        "disclaimer": gs(test, "report_disclaimer"),
    })
}

/// Completed laboratory tests of the project or of its boreholes, as report items.
pub fn project_lab(project: &Record, borehole_ids: &[String]) -> AppResult<Vec<Value>> {
    let ids: HashSet<String> = borehole_ids.iter().map(|b| b.to_lowercase()).collect();
    let mut tests: Vec<Record> = records::list_records("lab_tests")?
        .into_iter()
        .filter(|t| {
            g(t, "status").as_str() == Some("done")
                && (py_eq(g(t, "project_id"), g(project, "id"))
                    || ids.contains(&str_or(t, "borehole_id").to_lowercase()))
        })
        .collect();
    // key: (str(borehole_id), _num(depth_top) or 0, str(test_type))
    tests.sort_by(|a, b| {
        let depth = |t: &Record| number(g(t, "depth_top")).unwrap_or(0.0);
        str_get(a, "borehole_id")
            .cmp(&str_get(b, "borehole_id"))
            .then(
                depth(a)
                    .partial_cmp(&depth(b))
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(str_get(a, "test_type").cmp(&str_get(b, "test_type")))
    });
    Ok(tests.iter().map(lab_item).collect())
}

/// `_spt_stats`: SPT N per soil class of the stratum the test lies in.
fn spt_stats(boreholes: &[Value]) -> Vec<Value> {
    let mut groups: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut refusals: BTreeMap<String, i64> = BTreeMap::new();
    for bh in boreholes {
        let layers = rows(&bh["layers"]);
        for test in rows(&bh["spt"]) {
            let Some(depth) = number(g(test, "depth")) else {
                continue;
            };
            let bounds = |x: &Map<String, Value>| (number(g(x, "top")), number(g(x, "base")));
            let layer = layers
                .iter()
                .find(|x| matches!(bounds(x), (Some(t), Some(b)) if t <= depth && depth < b))
                .or_else(|| {
                    layers.iter().find(
                        |x| matches!(bounds(x), (Some(t), Some(b)) if t <= depth && depth <= b),
                    )
                });
            let group = layer
                .map(|x| g(x, "uscs"))
                .filter(|u| py::truthy(u))
                .map(py::str_of)
                .unwrap_or_else(|| "–".to_string());
            if py::truthy(g(test, "refusal")) {
                *refusals.entry(group).or_insert(0) += 1;
            } else if let Some(n) = number(g(test, "n")) {
                groups.entry(group).or_default().push(n);
            }
        }
    }
    let all: BTreeSet<&String> = groups.keys().chain(refusals.keys()).collect();
    all.into_iter()
        .map(|group| {
            let values = groups.get(group).map(Vec::as_slice).unwrap_or(&[]);
            let (min, max, mean) = if values.is_empty() {
                (Value::Null, Value::Null, Value::Null)
            } else {
                (
                    json!(values.iter().copied().fold(f64::INFINITY, f64::min)),
                    json!(values.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
                    json!(py_round(py_sum(values) / values.len() as f64, 1)),
                )
            };
            json!({"uscs": group, "count": values.len(), "refusals": refusals.get(group).copied().unwrap_or(0),
                   "min": min, "max": max, "mean": mean})
        })
        .collect()
}

/// `_lab_stats`: count, range and mean of each numeric result per test.
fn lab_stats(lab: &[Value]) -> Vec<Value> {
    let mut found: IndexMap<(String, String), Vec<f64>> = IndexMap::new();
    let mut labels: IndexMap<(String, String), (Value, Value)> = IndexMap::new();
    for item in lab {
        for v in rows(&item["values"]) {
            let Some(n) = number(g(v, "value")) else {
                continue;
            };
            let key = (py::str_of(&item["test_type"]), py::str_of(g(v, "key")));
            found.entry(key.clone()).or_default().push(n);
            labels.insert(key, (item["test_label"].clone(), g(v, "label").clone()));
        }
    }
    let mut out: Vec<Value> = found
        .iter()
        .map(|(key, values)| {
            let (test, label) = labels[key].clone();
            json!({"test": test, "label": label, "count": values.len(),
                   "min": values.iter().copied().fold(f64::INFINITY, f64::min),
                   "max": values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                   "mean": py_round(py_sum(values) / values.len() as f64, 3)})
        })
        .collect();
    out.sort_by(|a, b| {
        py::str_of(&a["test"])
            .cmp(&py::str_of(&b["test"]))
            .then(py::str_of(&a["label"]).cmp(&py::str_of(&b["label"])))
    });
    out
}

/// `round(sum(x or 0 for x in values), 2)`: an int 0 when nothing is a non-zero float (Python
/// adds the int 0 for each missing value), else the rounded float sum.
fn metres(values: impl Iterator<Item = Option<f64>>) -> Value {
    let floats: Vec<f64> = values.flatten().filter(|x| *x != 0.0).collect();
    if floats.is_empty() {
        json!(0)
    } else {
        json!(py_round(py_sum(&floats), 2))
    }
}

/// `sorted(Counter(labels).items())` as `[[label, count]]`.
fn counted(labels: impl Iterator<Item = Value>) -> Value {
    let mut counts: IndexMap<String, (Value, usize)> = IndexMap::new();
    for label in labels {
        counts.entry(py::str_of(&label)).or_insert((label, 0)).1 += 1;
    }
    let mut items: Vec<(String, (Value, usize))> = counts.into_iter().collect();
    items.sort_by(|a, b| a.0.cmp(&b.0).then(a.1 .1.cmp(&b.1 .1)));
    Value::Array(
        items
            .into_iter()
            .map(|(_, (label, n))| json!([label, n]))
            .collect(),
    )
}

/// Everything the report sections draw on, for one project.
pub fn project_data(project: &Record) -> AppResult<Value> {
    let logs = sorted_logs(project_logs(project, None)?);
    let all_det = all_details()?;
    let boreholes: Vec<Value> = logs
        .iter()
        .map(|r| borehole_data(r, all_det.get(&str_gs(r, "BoreholeID"))))
        .collect();
    let pid = g_or(project, "id", json!("-"));

    let mut cpt_records: Vec<Record> = records::list_records("cpt")?
        .into_iter()
        .filter(|x| py_eq(g(x, "project_id"), &pid))
        .collect();
    cpt_records.sort_by_key(|x| str_get(x, "test_id"));
    let cpt: Vec<Value> = cpt_records
        .iter()
        .map(|c| {
            let qcs: Vec<f64> = rows(g(c, "readings"))
                .into_iter()
                .filter_map(|r| number(g(r, "qc")))
                .collect();
            let max_qc = qcs.iter().copied().reduce(f64::max);
            let unit = if g_or(c, "qc_unit", json!("kgcm2")) == json!("kgcm2") {
                "kg/cm²"
            } else {
                "MPa"
            };
            json!({"id": g(c, "id"), "test_id": gs(c, "test_id"), "date": gs(c, "date"),
                   "final_depth": g(c, "final_depth"), "gw_depth": g(c, "gw_depth"),
                   "max_qc": opt_float(max_qc), "unit": unit, "readings": qcs.len(), "summary": gs(c, "summary")})
        })
        .collect();

    let method_labels: IndexMap<String, Value> = entity_options("field_activities", "method")
        .iter()
        .filter_map(Value::as_array)
        .filter_map(|o| Some((o.first()?.as_str()?.to_string(), o.get(1)?.clone())))
        .collect();
    let mut activities: Vec<Record> = records::list_records("field_activities")?
        .into_iter()
        .filter(|x| py_eq(g(x, "project_id"), &pid))
        .collect();
    activities.sort_by(|a, b| {
        str_get(a, "date")
            .cmp(&str_get(b, "date"))
            .then(str_get(a, "code").cmp(&str_get(b, "code")))
    });
    let field: Vec<Value> = activities
        .iter()
        .map(|a| {
            let method = gs(a, "method");
            let method_label = method
                .as_str()
                .and_then(|m| method_labels.get(m).cloned())
                .unwrap_or_else(|| method.clone());
            json!({"id": g(a, "id"), "code": gs(a, "code"), "method": method, "method_label": method_label,
                   "date": gs(a, "date"), "borehole_id": gs(a, "borehole_id"), "summary": gs(a, "summary"),
                   "results": gs(a, "results"), "calc": g_or(a, "results_calc", json!({}))})
        })
        .collect();

    let ids: Vec<String> = boreholes.iter().map(|b| py::str_of(&b["id"])).collect();
    let lab = project_lab(project, &ids)?;

    let type_options = entity_options("analyses", "type");
    let mut analysis_records: Vec<Record> = records::list_records("analyses")?
        .into_iter()
        .filter(|x| py_eq(g(x, "project_id"), &pid))
        .collect();
    analysis_records.sort_by(|a, b| {
        str_get(a, "type")
            .cmp(&str_get(b, "type"))
            .then(str_get(a, "title").cmp(&str_get(b, "title")))
    });
    let analyses: Vec<Value> = analysis_records
        .iter()
        .map(|a| {
            json!({"id": g(a, "id"), "title": gs(a, "title"), "type": gs(a, "type"),
                   "type_label": label(type_options, g(a, "type")),
                   "borehole_id": gs(a, "borehole_id"), "summary": gs(a, "summary"),
                   "results": g_or(a, "results", json!({}))})
        })
        .collect();

    let samples: Vec<&Value> = boreholes
        .iter()
        .flat_map(|b| b["samples"].as_array().into_iter().flatten())
        .collect();
    let scope = json!({
        "boreholes": boreholes.len(),
        "metres": metres(boreholes.iter().map(|b| b["final_depth"].as_f64())),
        "spt": boreholes.iter().map(|b| list_len(&b["spt"])).sum::<usize>(),
        "samples": samples.len(),
        "undisturbed": samples.iter().filter(|s| UNDISTURBED.contains(&py::str_of(&s["type"]).to_uppercase().as_str())).count(),
        "core_runs": boreholes.iter().map(|b| b["core_runs"].as_u64().unwrap_or(0)).sum::<u64>(),
        "cpt": cpt.len(),
        "cpt_metres": metres(cpt.iter().map(|c| number(&c["final_depth"]))),
        "field": counted(field.iter().map(|f| f["method_label"].clone())),
        "lab": counted(lab.iter().map(|x| x["test_label"].clone())),
        "analyses": analyses.len(),
    });
    let parameters = json!({"spt": spt_stats(&boreholes), "lab": lab_stats(&lab)});
    Ok(
        json!({"boreholes": boreholes, "cpt": cpt, "field": field, "lab": lab, "analyses": analyses,
              "scope": scope, "parameters": parameters}),
    )
}

// --------------------------------------------------------------------------- the report

/// Reports written before the templates: the old layout as sections.
fn legacy_sections(report: &Record) -> Vec<Value> {
    let rows = [
        ("summary", "Summary", "text", str_or(report, "summary")),
        ("scope", "Scope of work", "scope", str_or(report, "scope")),
        ("field", "Field investigation", "field", String::new()),
        ("cpt", "CPT / sondir", "cpt", String::new()),
        ("lab", "Laboratory results", "lab", String::new()),
        (
            "analyses",
            "Engineering analyses",
            "analyses:*",
            String::new(),
        ),
        (
            "recommendations",
            "Recommendations",
            "text",
            str_or(report, "recommendations"),
        ),
    ];
    rows.into_iter()
        .map(|(k, t, s, x)| json!({"key": k, "title": t, "source": s, "include": true, "text": x}))
        .collect()
}

/// The issuing company from the settings.
pub fn company() -> AppResult<Value> {
    let s = records::get_singleton("settings")?.unwrap_or_default();
    let org = config::org_name();
    let name = match s.get("company_name") {
        Some(v) if py::truthy(v) => v.clone(),
        _ => json!(py::strip(&org)),
    };
    Ok(
        json!({"name": name, "address": gs(&s, "address"), "phone": gs(&s, "phone"),
              "email": gs(&s, "email"), "npwp": gs(&s, "npwp"), "footer": gs(&s, "report_footer")}),
    )
}

/// The report's content (as issued) and warnings for the staff preview.
pub fn build(report: &Record) -> AppResult<(Value, Vec<Value>)> {
    let project = get("projects", &str_or(report, "project_id"))?;
    let client = get("clients", &str_or(&project, "client_id"))?;
    let data = project_data(&project)?;
    let catalog: IndexMap<String, String> =
        report_templates::reference_catalog().into_iter().collect();
    let sections: Vec<Value> = if py::truthy(g(report, "sections")) {
        g(report, "sections")
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s.get("include") != Some(&Value::Bool(false)))
            .cloned()
            .collect()
    } else {
        legacy_sections(report)
            .into_iter()
            .filter(|s| py::truthy(&s["text"]) || s["source"] != "text")
            .collect()
    };
    let template = g_or(report, "template", json!(""));
    let template_label = template
        .as_str()
        .and_then(report_templates::template)
        .map_or("", |(label, _)| label);
    let doc_sections: Vec<Value> = sections
        .iter()
        .filter_map(Value::as_object)
        .map(|s| {
            json!({"key": gs(s, "key"), "title": gs(s, "title"), "source": g_or(s, "source", json!("text")),
                   "text": gs(s, "text")})
        })
        .collect();
    let annexes: Vec<Value> = rows(g(report, "annexes"))
        .into_iter()
        .map(|a| json!({"kind": gs(a, "kind"), "title": gs(a, "title"), "ref": gs(a, "ref")}))
        .collect();
    let references: Vec<Value> = if py::truthy(g(report, "references")) {
        g(report, "references")
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let title = c
                    .as_str()
                    .and_then(|c| catalog.get(c))
                    .cloned()
                    .unwrap_or_default();
                json!({"code": c, "title": title})
            })
            .collect()
    } else {
        Vec::new()
    };
    let company = company()?;
    let content = json!({
        "document": {
            "type": REPORT_TYPE, "number": gs(report, "number"), "version": int_or_one(g(report, "version")),
            "title": gs(report, "title"), "date": gs(report, "date"), "template": template,
            "template_label": template_label,
            "revision_note": gs(report, "revision_note"),
            "prepared_by": gs(report, "prepared_by"), "reviewed_by": gs(report, "reviewed_by"),
            "approved_by": gs(report, "approved_by"),
            "sections": doc_sections,
            "annexes": annexes,
            "references": references,
            "other_references": gs(report, "other_references"),
        },
        "company": company,
        "project": {"name": gs(&project, "name"), "code": gs(&project, "code"), "location": gs(&project, "location"),
                    "province": gs(&project, "province"),
                    "client": {"name": gs(&client, "name"), "address": gs(&client, "address"),
                               "contact_person": gs(&client, "contact_person")}},
        "data": data,
    });
    let mut warnings: Vec<Value> = Vec::new();
    if project.is_empty() {
        warnings.push(json!({"text": "The project of this report was not found"}));
    }
    let data = &content["data"];
    let pending = rows(&data["lab"])
        .iter()
        .filter(|x| !py::truthy(g(x, "authorised")))
        .count();
    if pending > 0 {
        warnings.push(json!({"text": "{n} laboratory results are not authorised yet; they are marked in the report",
                             "vars": {"n": pending}}));
    }
    for s in rows(&content["document"]["sections"]) {
        if g(s, "source") == "text" && py::strip(&str_get(s, "text")).is_empty() {
            warnings.push(json!({"text": "Section \"{title}\" has no text yet", "vars": {"title": g(s, "title")}}));
        }
    }
    if !py::truthy(&data["boreholes"]) && !py::truthy(&data["cpt"]) {
        warnings.push(json!({"text": "No boreholes or CPT are linked to the project yet"}));
    }
    Ok((content, warnings))
}

/// The status shown in lists, from the approval state.
fn status_of(state: &str) -> &'static str {
    match state {
        "submitted" | "reviewed" => "review",
        "approved" => "approved",
        _ => "draft",
    }
}

fn family_of(record: &Record) -> Value {
    g_or(record, "family_id", g(record, "id").clone())
}

/// Compute hook of `project_reports`: outline from the template, version, number, status.
pub fn compute_report(record: &mut Record) -> AppResult<()> {
    let state = records::wf_state(record);
    if g(record, "status") != "superseded" {
        record.insert("status".into(), json!(status_of(&state)));
    }
    let template = g_or(record, "template", json!(""));
    if py::truthy(&template) && !py::truthy(g(record, "sections")) {
        let mut rows = report_templates::outline(template.as_str().unwrap_or(""));
        let legacy = [
            ("summary", g(record, "summary").clone()),
            ("scope", g(record, "scope").clone()),
            ("recommendations", g(record, "recommendations").clone()),
            ("foundation", g(record, "recommendations").clone()),
        ];
        for row in &mut rows {
            let key = py::str_of(&row["key"]);
            if let Some((_, text)) = legacy.iter().find(|(k, _)| *k == key) {
                if py::truthy(text) && !py::truthy(&row["text"]) {
                    row["text"] = text.clone();
                }
            }
        }
        record.insert("sections".into(), Value::Array(rows));
    }
    if let Some(Value::Array(sections)) = record.get_mut("sections") {
        for row in sections.iter_mut().filter_map(Value::as_object_mut) {
            let source = g_or(row, "source", json!("text"));
            row.insert("source".into(), source.clone());
            // A source that is not text is refused too (Python failed with a server error).
            if !source.as_str().is_some_and(report_templates::valid_source) {
                return Err(AppError::Invalid(
                    "A section has an unknown content source".into(),
                ));
            }
            if g(row, "include").is_null() {
                row.insert("include".into(), json!(true));
            }
        }
    }
    let own_id = g(record, "id").clone();
    let mut family = own_id.clone();
    let mut version = 1;
    let previous = str_or(record, "supersedes_id");
    if !previous.is_empty() {
        let prev = get("project_reports", &previous)?;
        if prev.is_empty() || g(&prev, "id") == &own_id {
            return Err(AppError::Invalid(
                "The earlier version of this report was not found".into(),
            ));
        }
        if g(&prev, "wf_status") != "approved" {
            return Err(AppError::Invalid(
                "Only an approved report can be replaced by a new version".into(),
            ));
        }
        family = family_of(&prev);
        let siblings: Vec<Record> = records::list_records("project_reports")?
            .into_iter()
            .filter(|r| family_of(r) == family && g(r, "id") != &own_id)
            .collect();
        if siblings.iter().any(|r| g(r, "wf_status") != "approved") {
            return Err(AppError::Conflict(
                "A newer version of this report is still open; finish it first".into(),
            ));
        }
        let prev_version = int_or_one(g(&prev, "version"));
        if siblings
            .iter()
            .any(|r| int_or_one(g(r, "version")) > prev_version)
        {
            return Err(AppError::Invalid(
                "Choose the latest version of the report to revise".into(),
            ));
        }
        version = siblings
            .iter()
            .map(|r| int_or_one(g(r, "version")))
            .max()
            .unwrap_or(1)
            + 1;
        let number = prev
            .get("number")
            .cloned()
            .unwrap_or_else(|| g(record, "number").clone());
        let project_id = prev
            .get("project_id")
            .cloned()
            .unwrap_or_else(|| g(record, "project_id").clone());
        record.insert("number".into(), number);
        record.insert("project_id".into(), project_id);
        if py::strip(&str_or(record, "revision_note")).is_empty() {
            return Err(AppError::Invalid(
                "Write the revision note: what changed in this version".into(),
            ));
        }
    }
    record.insert("family_id".into(), family.clone());
    record.insert("version".into(), json!(version));
    let wanted = py::strip(&str_or(record, "number")).to_lowercase();
    for other in records::list_records("project_reports")? {
        if g(&other, "id") != &own_id
            && family_of(&other) != family
            && py::strip(&str_or(&other, "number")).to_lowercase() == wanted
        {
            return Err(AppError::Conflict(format!(
                "Report number '{}' is already used",
                str_get(record, "number")
            )));
        }
    }
    Ok(())
}

/// Approval-step hook of `project_reports`: signatories from the flow, issue and seal on
/// approval, seal withdrawn on reopening.
pub fn on_workflow(record: &mut Record, action: &str, email: &str, _role: &str) -> AppResult<()> {
    let state = records::wf_state(record);
    if action == "reopen" && g(record, "status") == "superseded" {
        return Err(AppError::Conflict(
            "A newer version replaces this report; make a new version instead of reopening it"
                .into(),
        ));
    }
    if action == "submit" && !py::truthy(g(record, "prepared_by")) {
        record.insert("prepared_by".into(), json!(email));
    }
    if action == "review" {
        record.insert("reviewed_by".into(), json!(email));
    }
    if action == "approve" {
        record.insert("approved_by".into(), json!(email));
    }
    record.insert("status".into(), json!(status_of(&state)));
    let family = family_of(record);
    let family_text = py::str_of(&family);
    if action == "reopen" {
        seals::revoke("project_reports", &family_text)?;
        return Ok(());
    }
    if action != "approve" {
        return Ok(());
    }
    let (content, _) = build(record)?;
    let number = format!(
        "{} v{}",
        str_gs(record, "number"),
        int_or_one(g(record, "version"))
    );
    let id = str_get(record, "id");
    let seal = seals::issue(
        REPORT_TYPE,
        "project_reports",
        &id,
        &family_text,
        Meta {
            number: json!(number),
            title: gs(record, "title"),
            project: content["project"]["name"].clone(),
            issuer: content["company"]["name"].clone(),
        },
        email,
        &content,
    )?;
    record.insert("seal_hash".into(), g(&seal, "hash").clone());
    record.insert("seal_code".into(), g(&seal, "code").clone());
    record.insert("sealed_at".into(), g(&seal, "issued_at").clone());
    // The version this one replaces is marked superseded.
    for mut other in records::list_records("project_reports")? {
        if g(&other, "id") != g(record, "id")
            && family_of(&other) == family
            && g(&other, "wf_status") == "approved"
            && g(&other, "status") != "superseded"
        {
            other.insert("status".into(), json!("superseded"));
            other.insert("superseded_by".into(), g(record, "id").clone());
            records::write_record("project_reports", &other)?;
        }
    }
    Ok(())
}

/// For staff: the content (frozen when issued), the seal, and whether the live data still
/// matches.
pub fn report_view(report: &Record) -> AppResult<Value> {
    let seal = if py::truthy(g(report, "seal_hash")) {
        seals::lookup(&str_or(report, "seal_hash"))?
    } else {
        None
    };
    let (content, warnings) = build(report)?;
    if let Some(seal) = seal.as_ref().filter(|s| !s.is_empty()) {
        if g(report, "wf_status") == "approved" {
            let issued = g(seal, "sealed");
            let mut live = issued.as_object().cloned().unwrap_or_default();
            live.insert("content".into(), content);
            let changed = seals::digest(&seals::finite(&Value::Object(live))).as_str()
                != g(seal, "hash").as_str().unwrap_or("\0");
            return Ok(
                json!({"content": issued.get("content").cloned().unwrap_or(Value::Null), "warnings": [],
                             "seal": seals::summary(Some(seal))?, "changed_since_issue": changed}),
            );
        }
    }
    Ok(
        json!({"content": content, "warnings": warnings, "seal": seals::summary(seal.as_ref())?,
              "changed_since_issue": false}),
    )
}

// --------------------------------------------------------------------------- laboratory seals

fn lab_project_name(test: &Record) -> AppResult<String> {
    let project = get("projects", &str_or(test, "project_id"))?;
    if !project.is_empty() {
        return Ok(str_or(&project, "name"));
    }
    let row = if py::truthy(g(test, "borehole_id")) {
        get_report(&str_get(test, "borehole_id"))?
    } else {
        None
    };
    Ok(row.map(|r| str_or(&r, "ProjectName")).unwrap_or_default())
}

/// Compute hook of `lab_tests` (after the laboratory's own checks): seals newly authorised
/// results and withdraws the seal when the authorisation is withdrawn.
pub fn seal_lab_test(record: &mut Record) -> AppResult<()> {
    let previous = get("lab_tests", &str_or(record, "id"))?;
    let now = py::truthy(g(record, "authorised"));
    let was = py::truthy(g(&previous, "authorised"));
    if now && !was {
        let mut item = lab_item(record);
        if let Some(map) = item.as_object_mut() {
            map.shift_remove("seal_code");
        }
        let test_label = item["test_label"].clone();
        let content = json!({"test": item, "raw": g_or(record, "raw", json!({})),
                             "calc_summary": gs(record, "summary"),
                             "technician": gs(record, "technician"), "received": gs(record, "received"),
                             "uncertainty": gs(record, "uncertainty"), "authorised_by": gs(record, "authorised_by")});
        let project = lab_project_name(record)?;
        let id = str_get(record, "id");
        let issued_by = match g(record, "authorised_by") {
            v if py::truthy(v) => py::str_of(v),
            _ => str_or(record, "updated_by"),
        };
        let seal = seals::issue(
            LAB_TYPE,
            "lab_tests",
            &id,
            &id,
            Meta {
                number: json!(format!(
                    "{} / {}",
                    str_gs(record, "borehole_id"),
                    str_gs(record, "sample_ref")
                )),
                title: test_label,
                project: json!(project),
                issuer: company()?["name"].clone(),
            },
            &issued_by,
            &content,
        )?;
        record.insert("seal_hash".into(), g(&seal, "hash").clone());
        record.insert("seal_code".into(), g(&seal, "code").clone());
        record.insert("sealed_at".into(), g(&seal, "issued_at").clone());
    } else if was && !now && py::truthy(g(record, "id")) {
        seals::revoke("lab_tests", &str_get(record, "id"))?;
    }
    Ok(())
}

// --------------------------------------------------------------------------- client accounts

/// The projects of the client account's clients, newest start first.
pub fn client_projects(client_ids: &[Value]) -> AppResult<Vec<Record>> {
    if client_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Record> = records::list_records("projects")?
        .into_iter()
        .filter(|p| client_ids.contains(g(p, "client_id")))
        .collect();
    // sorted(..., reverse=True) keeps equal keys in their original order.
    out.sort_by_key(|p| std::cmp::Reverse(str_or(p, "start_date")));
    Ok(out)
}

/// Approved, sealed reports of a project.
pub fn issued_reports(project_id: &Value) -> AppResult<Vec<Record>> {
    let mut out: Vec<Record> = records::list_records("project_reports")?
        .into_iter()
        .filter(|r| {
            py_eq(g(r, "project_id"), project_id)
                && g(r, "wf_status") == "approved"
                && py::truthy(g(r, "seal_hash"))
        })
        .collect();
    out.sort_by(|a, b| {
        str_get(a, "number")
            .cmp(&str_get(b, "number"))
            .then(int_or_one(g(b, "version")).cmp(&int_or_one(g(a, "version"))))
    });
    Ok(out)
}

pub fn client_overview(client_ids: &[Value]) -> AppResult<Value> {
    let clients: Vec<Value> = records::list_records("clients")?
        .into_iter()
        .filter(|c| client_ids.contains(g(c, "id")))
        .map(|c| json!({"id": g(&c, "id"), "name": gs(&c, "name")}))
        .collect();
    let rows = load_reports()?;
    let lab_all = records::list_records("lab_tests")?;
    let mut projects = Vec::new();
    for p in client_projects(client_ids)? {
        let logs = sorted_logs(project_logs(&p, Some(&rows))?);
        let ids: HashSet<String> = logs
            .iter()
            .map(|r| str_get(r, "BoreholeID").to_lowercase())
            .collect();
        let pid = g(&p, "id");
        let lab = lab_all
            .iter()
            .filter(|t| {
                g(t, "status") == "done"
                    && py::truthy(g(t, "authorised"))
                    && (py_eq(g(t, "project_id"), pid)
                        || ids.contains(&str_or(t, "borehole_id").to_lowercase()))
            })
            .count();
        let reports: Vec<Value> = issued_reports(pid)?
            .iter()
            .map(|r| {
                json!({"id": g(r, "id"), "number": gs(r, "number"), "version": int_or_one(g(r, "version")),
                       "title": gs(r, "title"), "date": gs(r, "date"), "current": g(r, "status") != "superseded",
                       "code": seals::format_code(&str_or(r, "seal_code"))})
            })
            .collect();
        let boreholes: Vec<Value> = logs
            .iter()
            .map(|r| {
                let gw = if gw_encountered(r) {
                    opt_float(number(g(r, "GroundwaterDepth_m")))
                } else {
                    Value::Null
                };
                json!({"id": gs(r, "BoreholeID"), "site": gs(r, "SiteName"), "start": gs(r, "StartDate"),
                       "final_depth": opt_float(number(g(r, "FinalDepth_m"))), "gw_depth": gw})
            })
            .collect();
        projects.push(json!({
            "id": pid, "code": gs(&p, "code"), "name": gs(&p, "name"), "location": gs(&p, "location"),
            "status": gs(&p, "status"),
            "reports": reports,
            "boreholes": boreholes,
            "lab_results": lab,
        }));
    }
    Ok(json!({"clients": clients, "projects": projects}))
}

pub fn client_project(client_ids: &[Value], project_id: &str) -> AppResult<Option<Record>> {
    Ok(client_projects(client_ids)?
        .into_iter()
        .find(|p| g(p, "id").as_str() == Some(project_id)))
}

pub fn client_report(client_ids: &[Value], report_id: &str) -> AppResult<Option<Value>> {
    let report = get("project_reports", report_id)?;
    if report.is_empty()
        || g(&report, "wf_status") != "approved"
        || !py::truthy(g(&report, "seal_hash"))
    {
        return Ok(None);
    }
    if client_project(client_ids, &str_or(&report, "project_id"))?.is_none() {
        return Ok(None);
    }
    let Some(seal) = seals::lookup(&str_get(&report, "seal_hash"))?.filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let content = g(&seal, "sealed")
        .get("content")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Some(
        json!({"content": content, "seal": seals::public_view(&seal)?}),
    ))
}

pub fn client_borehole(client_ids: &[Value], borehole_id: &str) -> AppResult<Option<Value>> {
    let Some(row) = get_report(borehole_id)?.filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    if !client_projects(client_ids)?
        .iter()
        .any(|p| same(g(p, "name"), g(&row, "ProjectName")))
    {
        return Ok(None);
    }
    let det = get_details(&str_get(&row, "BoreholeID"))?;
    let report: Map<String, Value> = BOREHOLE_FIELDS
        .iter()
        .map(|k| (k.to_string(), gs(&row, k)))
        .collect();
    Ok(Some(json!({
        "report": report,
        "details": {"layers": g(&det, "layers"), "spt": g(&det, "spt"), "samples": g(&det, "samples"),
                    "core": g(&det, "core"), "photos": []},
    })))
}

pub fn client_lab(client_ids: &[Value], project_id: &str) -> AppResult<Option<Vec<Value>>> {
    let Some(project) = client_project(client_ids, project_id)? else {
        return Ok(None);
    };
    let ids: Vec<String> = project_logs(&project, None)?
        .iter()
        .map(|r| str_get(r, "BoreholeID"))
        .collect();
    Ok(Some(
        project_lab(&project, &ids)?
            .into_iter()
            .filter(|item| item["authorised"] == true)
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(value: Value) -> Record {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn helpers() {
        assert_eq!(int_or_one(&json!(null)), 1);
        assert_eq!(int_or_one(&json!(0)), 1);
        assert_eq!(int_or_one(&json!(3)), 3);
        assert_eq!(int_or_one(&json!(2.9)), 2);
        assert_eq!(int_or_one(&json!(" 4 ")), 4);
        assert!(same(&json!(" Gedung Contoh "), &json!("gedung contoh")));
        assert!(same(&json!(null), &json!("")));
        assert!(gw_encountered(&rec(
            json!({"GroundwaterEncountered": true})
        )));
        assert!(gw_encountered(&rec(
            json!({"GroundwaterEncountered": " Yes"})
        )));
        assert!(!gw_encountered(&rec(
            json!({"GroundwaterEncountered": "False"})
        )));
        assert!(!gw_encountered(&rec(json!({}))));
        let options = vec![json!(["bearing", "Bearing"]), json!(["pile", "Pile"])];
        assert_eq!(label(&options, &json!("pile")), "Pile");
        assert_eq!(label(&options, &json!("x")), "x");
        assert_eq!(label(&options, &json!(null)), "");
    }

    #[test]
    fn metres_keeps_python_int_and_float() {
        assert_eq!(pyjson_of(&metres([].into_iter())), "0");
        assert_eq!(pyjson_of(&metres([None, Some(0.0)].into_iter())), "0");
        assert_eq!(
            pyjson_of(&metres([Some(20.0), Some(20.0)].into_iter())),
            "40.0"
        );
        assert_eq!(
            pyjson_of(&metres([Some(0.1), Some(0.2), None].into_iter())),
            "0.3"
        );
    }

    fn pyjson_of(v: &Value) -> String {
        crate::pyjson::compact(v)
    }

    /// The fixture of `test_client_reports.py`: two boreholes with the same depth data.
    fn boreholes() -> Vec<Value> {
        let det = json!({"layers": [{"top": 0.0, "base": 6.0, "uscs": "CH", "description": "Lempung lunak"},
                                    {"top": 6.0, "base": 20.0, "uscs": "SM", "description": ""}],
                         "spt": [{"depth": 2.0, "seat": 1, "inc1": 2, "inc2": 2, "n": 4, "reported": "N=4"},
                                 {"depth": 8.0, "seat": 5, "inc1": 8, "inc2": 9, "n": 17, "reported": "N=17"},
                                 {"depth": 14.0, "seat": 9, "inc1": 12, "inc2": 14, "n": 26, "reported": "N=26"}],
                         "samples": [{"top": 2.0, "base": 2.5, "type": "U", "ref": "UDS-1"}], "core": [], "photos": []});
        ["BH-01", "BH-02"]
            .iter()
            .map(|id| {
                let row = rec(
                    json!({"BoreholeID": id, "FinalDepth_m": "20", "GroundwaterEncountered": "True",
                                     "GroundwaterDepth_m": "3,5", "Latitude": ""}),
                );
                borehole_data(&row, Some(&det))
            })
            .collect()
    }

    #[test]
    fn borehole_section_data() {
        let bh = &boreholes()[0];
        assert_eq!(bh["final_depth"], json!(20.0));
        assert_eq!(pyjson_of(&bh["final_depth"]), "20.0");
        assert_eq!(bh["gw_depth"], json!(3.5));
        assert_eq!(bh["latitude"], Value::Null);
        assert_eq!(bh["site"], "");
        assert_eq!(
            bh["spt"][1],
            json!({"depth": 8.0, "n": 17, "reported": "N=17", "refusal": false})
        );
        assert_eq!(bh["layers"][0]["uscs"], "CH");
        assert_eq!(bh["core_runs"], 0);
        let keys: Vec<&String> = bh.as_object().unwrap().keys().collect();
        assert_eq!(keys[..4], ["id", "site", "start", "end"]);
        let none = borehole_data(
            &rec(
                json!({"BoreholeID": "X", "GroundwaterEncountered": "no", "GroundwaterDepth_m": "4"}),
            ),
            None,
        );
        assert_eq!(none["gw_depth"], Value::Null);
        assert_eq!(none["layers"], json!([]));
    }

    #[test]
    fn spt_statistics_per_soil_class() {
        let stats = spt_stats(&boreholes());
        assert_eq!(
            stats,
            vec![
                json!({"uscs": "CH", "count": 2, "refusals": 0, "min": 4.0, "max": 4.0, "mean": 4.0}),
                json!({"uscs": "SM", "count": 4, "refusals": 0, "min": 17.0, "max": 26.0, "mean": 21.5}),
            ]
        );
        // A test below the last stratum and a refusal.
        let det = json!({"layers": [{"top": 0.0, "base": 6.0, "uscs": "CL"}],
                         "spt": [{"depth": 6.0, "n": 10, "reported": "N=10"}, {"depth": 9.0, "n": 50, "reported": "50/120mm"},
                                 {"depth": 3.0, "n": 7, "reported": "N=7"}, {"depth": 4.0, "n": 8, "reported": "N=8"}]});
        let bh = borehole_data(&rec(json!({"BoreholeID": "A"})), Some(&det));
        let stats = spt_stats(&[bh]);
        assert_eq!(
            stats[0],
            json!({"uscs": "CL", "count": 3, "refusals": 0, "min": 7.0, "max": 10.0, "mean": 8.3})
        );
        assert_eq!(
            stats[1],
            json!({"uscs": "–", "count": 0, "refusals": 1, "min": null, "max": null, "mean": null})
        );
    }

    #[test]
    fn lab_statistics() {
        let lab = vec![
            json!({"test_type": "atterberg", "test_label": "Atterberg limits",
                   "values": [{"key": "ll", "label": "Liquid limit", "value": 62}, {"key": "pl", "label": "Plastic limit", "value": "27"},
                              {"key": "ok", "label": "Flag", "value": true}]}),
            json!({"test_type": "atterberg", "test_label": "Atterberg limits",
                   "values": [{"key": "ll", "label": "Liquid limit", "value": 70.5}]}),
            json!({"test_type": "moisture", "test_label": "Moisture content",
                   "values": [{"key": "w", "label": "Water content", "value": "33,3"}]}),
        ];
        let stats = lab_stats(&lab);
        assert_eq!(stats.len(), 3);
        assert_eq!(
            stats[0],
            json!({"test": "Atterberg limits", "label": "Liquid limit", "count": 2, "min": 62.0, "max": 70.5, "mean": 66.25})
        );
        assert_eq!(stats[1]["label"], "Plastic limit");
        assert_eq!(
            stats[2],
            json!({"test": "Moisture content", "label": "Water content", "count": 1, "min": 33.3, "max": 33.3, "mean": 33.3})
        );
    }

    #[test]
    fn lab_items_use_the_result_definitions() {
        let test = rec(
            json!({"id": "a1", "borehole_id": "BH-01", "sample_ref": "UDS-1", "depth_top": 2,
                              "test_type": "atterberg", "results": {"ll": 62, "pl": 27, "pi": "", "zz": 1},
                              "authorised": true, "seal_code": "ABCDEF012345"}),
        );
        let item = lab_item(&test);
        assert_eq!(item["test_label"], "Atterberg limits");
        assert_eq!(item["seal_code"], "ABCD-EF01-2345");
        assert_eq!(item["authorised"], true);
        assert_eq!(item["depth_base"], Value::Null);
        assert_eq!(item["standard"], "");
        let keys: Vec<String> = item["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| py::str_of(&v["key"]))
            .collect();
        assert_eq!(keys, ["ll", "pl"]);
    }

    #[test]
    fn counted_items() {
        let out = counted(["b", "a", "b"].iter().map(|x| json!(x)));
        assert_eq!(out, json!([["a", 1], ["b", 2]]));
    }

    #[test]
    fn legacy_layout() {
        let report =
            rec(json!({"summary": "Ringkas", "recommendations": "Pondasi tiang", "scope": null}));
        let rows = legacy_sections(&report);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0]["text"], "Ringkas");
        assert_eq!(rows[1]["text"], "");
        assert_eq!(rows[6]["key"], "recommendations");
    }
}
