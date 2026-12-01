//! Work coordination: project tasks with phase templates, the field submission inbox, the crew
//! deployment roster and laboratory work orders with turnaround (port of `erp_work.py`; the
//! definitions are the entities `tasks`, `field_submissions`, `crew_deployments` and
//! `lab_work_orders`).
//!
//! Each `compute_*` function is a compute hook: it runs on every save inside the entity lock, fills
//! the readonly fields and refuses input that cannot be stored (`AppError::Invalid`). Values that
//! depend on today's date or on other records changing later (overdue tasks, who is on site, a work
//! order's progress) are also worked out live by the functions further down, used by
//! `routers/erp_work.rs`.
//!
//! Warnings use the format of the operations module: `[{"text": English template, "vars": {...},
//! "money": [...]}]`.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration, Local, NaiveDate};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::calcbase::{py_round, py_sum};
use crate::error::{AppError, AppResult};
use crate::fields::Entity;
use crate::records::{self, Record};
use crate::{docstore, entities, hooks, py, secrets};

// --------------------------------------------------------------------------- small helpers

fn error(message: &str) -> AppError {
    AppError::Invalid(message.to_string())
}

fn entity(name: &str) -> AppResult<&'static Entity> {
    entities::get(name).ok_or_else(|| AppError::Internal(format!("unknown entity {name}")))
}

/// `date.today()`: the server's local date.
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// `datetime.now(timezone.utc).isoformat(timespec="seconds")`.
fn now() -> String {
    py::utc_now_iso_seconds()
}

/// `date.fromisoformat(text)` (Python 3.11+: `YYYY-MM-DD`, `YYYYMMDD` and the ISO week forms).
pub fn iso_date(text: &str) -> Option<NaiveDate> {
    if !py::is_iso_date(text) {
        return None;
    }
    let b = text.as_bytes();
    let num = |s: &[u8]| s.iter().fold(0u32, |acc, d| acc * 10 + u32::from(d - b'0'));
    if let Some(w) = b.iter().position(|c| *c == b'W') {
        let year = num(&b[..4]) as i32;
        let week = num(&b[w + 1..w + 3]);
        let rest: Vec<u8> = b[w + 3..].iter().copied().filter(|c| *c != b'-').collect();
        let day = if rest.is_empty() { 1 } else { num(&rest) };
        use chrono::Weekday::*;
        let weekday = [Mon, Tue, Wed, Thu, Fri, Sat, Sun][(day.clamp(1, 7) - 1) as usize];
        return NaiveDate::from_isoywd_opt(year, week, weekday);
    }
    let digits: Vec<u8> = b.iter().copied().filter(|c| *c != b'-').collect();
    NaiveDate::from_ymd_opt(
        num(&digits[..4]) as i32,
        num(&digits[4..6]),
        num(&digits[6..8]),
    )
}

/// `_d`: a date from a stored value (`None` for empty or invalid values).
pub fn day_of(value: Option<&Value>) -> Option<NaiveDate> {
    let value = value.filter(|v| py::truthy(v))?;
    iso_date(&py::truncate(&py::str_of(value), 10))
}

fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Python's `float(value)` for a stored value (`None` when it fails).
fn py_float(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => crate::calcbase::parse_py_float(s),
        _ => None,
    }
}

/// `_n`: a number, 0.0 when empty or not a number.
fn n(value: Option<&Value>) -> f64 {
    if py::is_none_or_empty_str(value) {
        return 0.0;
    }
    value.and_then(py_float).unwrap_or(0.0)
}

/// `_opt`: a number or `None`.
fn opt_num(value: Option<&Value>) -> Option<f64> {
    if py::is_none_or_empty_str(value) {
        return None;
    }
    value.and_then(py_float)
}

/// `str(value)` of a value that may be missing (`None` → "None").
fn pystr(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), py::str_of)
}

/// `str(value or "")`.
fn or_str(value: Option<&Value>) -> String {
    py::str_or_empty(value)
}

/// `value or default`, keeping the stored value.
fn or_value(value: Option<&Value>, default: Value) -> Value {
    match value {
        Some(v) if py::truthy(v) => v.clone(),
        _ => default,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    py::truthy_opt(value)
}

/// The rows of a list field (`record.get(name) or []`), objects only.
fn rows<'a>(record: &'a Record, name: &str) -> Vec<&'a Map<String, Value>> {
    match record.get(name) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

fn list_len(record: &Record, name: &str) -> usize {
    match record.get(name) {
        Some(Value::Array(items)) => items.len(),
        _ => 0,
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map_or(28, |d| d.day())
}

/// Same day so many months later; the 31st becomes the last day of a shorter month.
pub fn add_months(d: NaiveDate, months: i64) -> NaiveDate {
    let index = i64::from(d.year()) * 12 + i64::from(d.month()) - 1 + months;
    let year = index.div_euclid(12) as i32;
    let month = (index.rem_euclid(12) + 1) as u32;
    let day = d.day().min(days_in_month(year, month));
    NaiveDate::from_ymd_opt(year, month, day).unwrap_or(d)
}

fn warn(out: &mut Vec<Value>, text: &str, vars: Value) {
    out.push(json!({"text": text, "vars": vars, "money": []}));
}

fn set_warnings(record: &mut Record, warnings: Vec<Value>) {
    let count = warnings.len() as f64;
    record.insert("warnings".into(), Value::Array(warnings));
    record.insert("warning_count".into(), json!(count));
}

fn list(entity: &str) -> AppResult<Vec<Record>> {
    records::list_records(entity)
}

/// Records by id (`{r["id"]: r for r in ...}`), in list order.
fn by_id(items: Vec<Record>) -> IndexMap<String, Record> {
    let mut out = IndexMap::new();
    for r in items {
        out.insert(pystr(r.get("id")), r);
    }
    out
}

/// The stored version of a record being saved (empty for a new one).
pub fn previous(entity: &str, record: &Record) -> AppResult<Record> {
    match records::get_record(entity, &or_str(record.get("id"))) {
        Ok(r) => Ok(r),
        Err(AppError::NotFound) => Ok(Record::new()),
        Err(e) => Err(e),
    }
}

/// Half up (Python's `round()` rounds half to even).
fn round_half_up(x: f64) -> i64 {
    if x >= 0.0 {
        (x + 0.5) as i64
    } else {
        -((-x + 0.5) as i64)
    }
}

/// `lab_authorisation_mode()`: "require" or "warn".
fn lab_authorisation_mode() -> AppResult<&'static str> {
    let saved = records::get_singleton("ops_settings")?.unwrap_or_default();
    Ok(
        if saved.get("lab_authorisation") == Some(&json!("require")) {
            "require"
        } else {
            "warn"
        },
    )
}

/// `separation_on()`: different people for each control step unless company settings turn it off.
fn separation_on() -> AppResult<bool> {
    let company = records::get_singleton("settings")?.unwrap_or_default();
    Ok(company.get("approval_separation") != Some(&Value::Bool(false)))
}

pub const MANAGEMENT: [&str; 3] = ["admin", "manager", "finance"];

// --------------------------------------------------------------------------- settings

/// Turnaround targets in days per test category: planning defaults for the laboratory to set from
/// its own capacity and the customer agreement (ISO/IEC 17025 7.1); not prices.
pub const LAB_CATEGORIES: [(&str, &str, i64); 8] = [
    (
        "index",
        "Index tests (water content, density, Gs, grain size, Atterberg)",
        5,
    ),
    ("compaction", "Compaction and CBR", 7),
    ("strength", "Strength (UCS, direct shear)", 7),
    ("triaxial", "Triaxial", 14),
    ("consolidation", "Consolidation and swelling", 21),
    ("rock", "Rock and aggregate tests", 10),
    ("chemical", "Chemical tests", 7),
    ("other", "Other tests", 10),
];

/// The settings of this module (fields of the operations settings).
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// `sla_<category>_days`, in the order of [`LAB_CATEGORIES`].
    pub sla: [i64; 8],
    pub lab_sla_basis: String,
    pub crew_warning_days: i64,
    pub induction_valid_months: i64,
}

impl Default for Settings {
    /// `DEFAULT_SETTINGS`.
    fn default() -> Self {
        Settings {
            sla: LAB_CATEGORIES.map(|(_, _, days)| days),
            lab_sla_basis: "working".into(),
            crew_warning_days: 14,
            induction_valid_months: 12,
        }
    }
}

impl Settings {
    fn sla_of(&self, category: &str) -> i64 {
        let i = LAB_CATEGORIES
            .iter()
            .position(|(k, _, _)| *k == category)
            .unwrap_or(LAB_CATEGORIES.len() - 1);
        self.sla[i]
    }
}

const TEST_CATEGORY: [(&str, &str); 20] = [
    ("moisture", "index"),
    ("density", "index"),
    ("specific_gravity", "index"),
    ("grain_size", "index"),
    ("atterberg", "index"),
    ("relative_density", "index"),
    ("compaction", "compaction"),
    ("cbr_lab", "compaction"),
    ("ucs", "strength"),
    ("direct_shear", "strength"),
    ("triaxial", "triaxial"),
    ("triaxial_cu", "triaxial"),
    ("triaxial_cd", "triaxial"),
    ("consolidation", "consolidation"),
    ("swelling", "consolidation"),
    ("crs", "consolidation"),
    ("la_abrasion", "rock"),
    ("soundness", "rock"),
    ("slake_durability", "rock"),
    ("point_load", "rock"),
];

/// Test types added later are placed by their key.
const KEYWORDS: [(&[&str], &str); 7] = [
    (&["triax"], "triaxial"),
    (&["consol", "oedo", "swell", "crs"], "consolidation"),
    (
        &[
            "ph",
            "sulfate",
            "sulphate",
            "chloride",
            "organic",
            "chem",
            "resistivity_lab",
        ],
        "chemical",
    ),
    (
        &["rock", "point_load", "abrasion", "slake", "sound"],
        "rock",
    ),
    (&["proctor", "compaction", "cbr"], "compaction"),
    (&["ucs", "shear", "vane"], "strength"),
    (
        &[
            "moisture",
            "density",
            "gravity",
            "grain",
            "sieve",
            "hydrometer",
            "atterberg",
            "limit",
        ],
        "index",
    ),
];

pub fn test_category(test_type: &str) -> &'static str {
    let key = test_type.to_lowercase();
    if let Some((_, cat)) = TEST_CATEGORY.iter().find(|(k, _)| *k == key) {
        return cat;
    }
    let parts: Vec<&str> = key.split('_').collect();
    for (words, cat) in KEYWORDS {
        if words
            .iter()
            .any(|w| *w == key || parts.contains(w) || (w.len() > 3 && key.contains(w)))
        {
            return cat;
        }
    }
    "other"
}

fn category_label(key: &str) -> &'static str {
    LAB_CATEGORIES
        .iter()
        .find(|(k, _, _)| *k == key)
        .map_or("", |(_, label, _)| label)
}

/// Python's `int(float)` (truncation); non-finite values keep the default.
fn int_of(value: f64, default: i64) -> i64 {
    if value.is_finite() {
        value.trunc() as i64
    } else {
        default
    }
}

/// The saved settings over the defaults.
pub fn settings() -> AppResult<Settings> {
    let saved = records::get_singleton("ops_settings")?.unwrap_or_default();
    let mut out = Settings::default();
    for (i, (key, _, days)) in LAB_CATEGORIES.iter().enumerate() {
        if let Some(v) = opt_num(saved.get(&format!("sla_{key}_days"))) {
            out.sla[i] = int_of(v, *days);
        }
    }
    if truthy(saved.get("lab_sla_basis")) {
        out.lab_sla_basis = pystr(saved.get("lab_sla_basis"));
    }
    if let Some(v) = opt_num(saved.get("crew_warning_days")) {
        out.crew_warning_days = int_of(v, 14);
    }
    if let Some(v) = opt_num(saved.get("induction_valid_months")) {
        out.induction_valid_months = int_of(v, 12);
    }
    Ok(out)
}

/// Turnaround target of a test type (`int(cfg[...] or default)`).
pub fn sla_days(test_type: &str, cfg: &Settings) -> i64 {
    let cat = test_category(test_type);
    match cfg.sla_of(cat) {
        0 => Settings::default().sla_of(cat),
        days => days,
    }
}

// --------------------------------------------------------------------------- working days

fn is_working(d: NaiveDate) -> bool {
    d.weekday().num_days_from_monday() < 5
}

/// The date n days after start: calendar days, or working days (Monday to Friday). Public holidays
/// are not known to the app; the due date is agreed by hand around them.
pub fn add_days(start: NaiveDate, n: i64, basis: &str) -> NaiveDate {
    if basis == "calendar" {
        return start + Duration::days(n);
    }
    let mut d = start;
    let mut left = n;
    while left > 0 {
        d += Duration::days(1);
        if is_working(d) {
            left -= 1;
        }
    }
    d
}

/// Days after a up to and including b (negative when b is before a).
pub fn days_between(a: NaiveDate, b: NaiveDate, basis: &str) -> i64 {
    if basis == "calendar" {
        return (b - a).num_days();
    }
    if b < a {
        return -days_between(b, a, basis);
    }
    let total = (b - a).num_days();
    let (full_weeks, rest) = (total / 7, total % 7);
    let mut count = full_weeks * 5;
    let mut d = a + Duration::days(full_weeks * 7);
    for _ in 0..rest {
        d += Duration::days(1);
        if is_working(d) {
            count += 1;
        }
    }
    count
}

// --------------------------------------------------------------------------- project tasks

pub const TASK_STATUS: [(&str, &str); 4] = [
    ("todo", "To do"),
    ("in_progress", "In progress"),
    ("blocked", "Blocked"),
    ("done", "Done"),
];

pub const PHASES: [(&str, &str); 8] = [
    ("reconnaissance", "Site reconnaissance"),
    ("mobilisation", "Mobilisation"),
    ("field_data", "Field data collection"),
    ("processing", "Data processing and laboratory"),
    ("analysis", "Analysis and interpretation"),
    ("report", "Report"),
    ("demobilisation", "Demobilisation"),
    ("other", "Other"),
];

/// Share of the project period from its start: (task starts, task is due). Field work takes the
/// first half; demobilisation follows it, processing and laboratory testing overlap it, the report
/// closes the period.
fn phase_window(phase: &str) -> (f64, f64) {
    match phase {
        "reconnaissance" => (0.0, 0.05),
        "mobilisation" => (0.03, 0.10),
        "field_data" => (0.10, 0.55),
        "processing" => (0.25, 0.72),
        "analysis" => (0.55, 0.85),
        "report" => (0.75, 1.0),
        "demobilisation" => (0.55, 0.62),
        _ => (0.0, 1.0),
    }
}

const FIELD_PHASES: &[&str] = &[
    "reconnaissance",
    "mobilisation",
    "field_data",
    "processing",
    "analysis",
    "report",
    "demobilisation",
];

fn service_phases(service: &str) -> Option<&'static [&'static str]> {
    match service {
        "geotechnical" | "cpt" | "geophysics" | "geology" | "survey" => Some(FIELD_PHASES),
        "laboratory" => Some(&["processing", "report"]),
        "analysis" => Some(&["analysis", "report"]),
        _ => None,
    }
}

fn checklist(phase: &str) -> &'static [&'static str] {
    match phase {
        "reconnaissance" => &[
            "Site access and work permits checked",
            "Underground utilities and overhead lines located",
            "Test points staked out and photographed",
        ],
        "mobilisation" => &[
            "Equipment inspected and calibration valid",
            "Crew safety induction and medical clearance checked",
            "Transport and accommodation arranged",
        ],
        "field_data" => &[
            "Daily reports sent to the office",
            "Logs and worksheets checked in the field",
            "Samples labelled and sent to the laboratory",
        ],
        "processing" => &[
            "Field data entered and checked",
            "Laboratory tests requested and received",
            "Laboratory results authorised",
        ],
        "analysis" => &[
            "Soil profile and design parameters chosen",
            "Engineering analyses checked by a second engineer",
        ],
        "report" => &[
            "Draft report reviewed",
            "Report approved and sent to the client",
        ],
        "demobilisation" => &[
            "Equipment returned and checked",
            "Site restored and test holes backfilled",
        ],
        _ => &[],
    }
}

pub const DEFAULT_PROJECT_DAYS: i64 = 60;
pub const TRIGGER_STATUSES: [&str; 2] = ["contract", "ongoing"];

fn phase_label(phase: &str) -> String {
    PHASES
        .iter()
        .find(|(k, _)| *k == phase)
        .map_or_else(|| phase.to_string(), |(_, l)| (*l).to_string())
}

/// Label of a service line (`dict(SERVICE_LINES)`, the options of the task's service field).
fn service_label(service: &str) -> String {
    entities::get("tasks")
        .and_then(|e| e.field("service"))
        .and_then(|f| f.options.as_ref())
        .and_then(|opts| {
            opts.iter().find_map(|o| match o.as_array() {
                Some(pair) if pair.first().and_then(Value::as_str) == Some(service) => {
                    pair.get(1).map(py::str_of)
                }
                _ => None,
            })
        })
        .unwrap_or_else(|| service.to_string())
}

pub fn generated_title(service_label: &str, phase: &str) -> String {
    format!("{} – {service_label}", phase_label(phase))
}

/// The phase tasks of a project: one per service and phase, dated over the project period. Without
/// an end date a period of [`DEFAULT_PROJECT_DAYS`] is assumed; without a start date, today.
pub fn standard_task_plan(project: &Record, today_: Option<NaiveDate>) -> Vec<Record> {
    let start = day_of(project.get("start_date"))
        .or(today_)
        .unwrap_or_else(today);
    let end = day_of(project.get("end_date"));
    let total = match end {
        Some(e) if e > start => (e - start).num_days(),
        _ => DEFAULT_PROJECT_DAYS,
    };
    let mut services: Vec<String> = match project.get("services") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| service_phases(s).is_some())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if services.is_empty() {
        services.push("geotechnical".into());
    }
    let leader = or_str(project.get("leader"));
    let mut out = Vec::new();
    for service in &services {
        let label = service_label(service);
        for (seq, phase) in service_phases(service).unwrap_or(&[]).iter().enumerate() {
            let (a, b) = phase_window(phase);
            let title = generated_title(&label, phase);
            let items: Vec<Value> = checklist(phase)
                .iter()
                .map(|c| json!({"item": c, "done": false}))
                .collect();
            let plan = json!({
                "template_key": format!("{service}:{phase}"), "service": service, "phase": phase,
                "sequence": seq + 1, "title": title, "generated_title": title,
                "start_date": iso(start + Duration::days(round_half_up(a * total as f64))),
                "due_date": iso(start + Duration::days(round_half_up(b * total as f64))),
                "checklist": items, "assignee": leader, "priority": "normal", "status": "todo",
            });
            if let Value::Object(m) = plan {
                out.push(m);
            }
        }
    }
    out
}

/// Creates the phase tasks the project does not have yet (never twice: matched by template key).
/// `pending`: the project is being saved and its document does not exist yet.
pub fn create_standard_tasks(project: &Record, user: &str, pending: bool) -> AppResult<Value> {
    let tasks = entity("tasks")?;
    let project_id = or_str(project.get("id"));
    let refs = |name: &str, rid: &str| -> AppResult<bool> {
        if pending && name == "projects" && rid == project_id {
            return Ok(true);
        }
        records::exists(name, rid)
    };
    let (created, skipped) = docstore::with_lock(&records::lock_name("tasks"), || {
        let mut have: HashSet<String> = list("tasks")?
            .iter()
            .filter(|t| t.get("project_id") == Some(&json!(project_id)))
            .map(|t| or_str(t.get("template_key")))
            .collect();
        let (mut created, mut skipped) = (0usize, 0usize);
        for plan in standard_task_plan(project, None) {
            let key = or_str(plan.get("template_key"));
            if have.contains(&key) {
                skipped += 1;
                continue;
            }
            let mut data: Record = plan
                .iter()
                .filter(|(k, _)| {
                    !matches!(k.as_str(), "template_key" | "generated_title" | "sequence")
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            data.insert("project_id".into(), json!(project_id));
            let mut record = records::clean(tasks, &data, &refs)?;
            let stamp = py::utc_now_iso();
            let sequence = plan.get("sequence").and_then(Value::as_f64).unwrap_or(0.0);
            for (k, v) in [
                ("id", json!(secrets::token_hex(8))),
                ("template_key", json!(key)),
                (
                    "generated_title",
                    plan.get("generated_title").cloned().unwrap_or(Value::Null),
                ),
                ("sequence", json!(sequence)),
                ("created_at", json!(stamp)),
                ("created_by", json!(user)),
                ("updated_at", json!(stamp)),
                ("updated_by", json!(user)),
            ] {
                record.insert(k.into(), v);
            }
            records::compute("tasks", &mut record, None)?;
            records::write_record("tasks", &record)?;
            have.insert(key);
            created += 1;
        }
        Ok::<_, AppError>((created, skipped))
    })?;
    Ok(json!({"created": created, "skipped": skipped}))
}

/// A standard task nobody has worked on: still to do, never edited after it was generated.
fn untouched(task: &Record) -> bool {
    truthy(task.get("template_key"))
        && task.get("status") == Some(&json!("todo"))
        && task.get("updated_at") == task.get("created_at")
        && list_len(task, "history") <= 1
}

/// Lock hook of projects: deleting a project removes its standard tasks when nothing else uses the
/// project and nobody worked on them.
pub fn project_delete_guard(
    project: &Record,
    _role: &str,
    action: &str,
) -> AppResult<Option<String>> {
    if action != "delete" {
        return Ok(None);
    }
    let id = project.get("id");
    let tasks: Vec<Record> = list("tasks")?
        .into_iter()
        .filter(|t| t.get("project_id") == id)
        .collect();
    if tasks.is_empty() || !tasks.iter().all(untouched) {
        return Ok(None);
    }
    if records::references_to("projects", &pystr(id))?
        .iter()
        .any(|r| !r.starts_with("Task "))
    {
        return Ok(None); // still used by quotations, worksheets ...: the delete is refused with the full list
    }
    docstore::with_lock(&records::lock_name("tasks"), || {
        for t in &tasks {
            docstore::delete(&records::doc_name("tasks", &pystr(t.get("id")))?)?;
        }
        Ok::<_, AppError>(())
    })?;
    Ok(None)
}

/// Compute hook of tasks.
pub fn compute_task(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let prev = previous("tasks", record)?;
    let (start, due) = (
        day_of(record.get("start_date")),
        day_of(record.get("due_date")),
    );
    if let (Some(s), Some(d)) = (start, due) {
        if d < s {
            return Err(error("The due date is before the start date"));
        }
    }
    let status = match record.get("status") {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => "todo".to_string(),
    };
    if status != "blocked" {
        record.insert("blocked_reason".into(), json!(""));
    }
    if status == "done" {
        if !(prev.get("status") == Some(&json!("done")) && truthy(prev.get("completed_at"))) {
            record.insert("completed_at".into(), json!(iso(today())));
        }
    } else {
        record.insert("completed_at".into(), json!(""));
    }
    let total = list_len(record, "checklist");
    let done = match record.get("checklist") {
        Some(Value::Array(items)) => items.iter().filter(|r| truthy(r.get("done"))).count(),
        _ => 0,
    };
    record.insert("checklist_done".into(), json!(done as f64));
    let pct = if total > 0 {
        json!(py_round(done as f64 / total as f64 * 100.0, 1))
    } else {
        Value::Null
    };
    record.insert("checklist_pct".into(), pct);
    if status == "blocked" && py::strip(&or_str(record.get("blocked_reason"))).is_empty() {
        warn(&mut warnings, "Write why the task is blocked", json!({}));
    }
    if status == "done" && total > 0 && done < total {
        warn(
            &mut warnings,
            "{n} checklist items are not ticked",
            json!({"n": total - done}),
        );
    }
    if !truthy(record.get("assignee")) {
        warn(&mut warnings, "Nobody is assigned to this task", json!({}));
    }
    let mut history: Vec<Value> = match (record.get("history"), prev.get("history")) {
        (Some(Value::Array(h)), _) if !h.is_empty() => h.clone(),
        (_, Some(Value::Array(h))) => h.clone(),
        _ => Vec::new(),
    };
    if prev.is_empty() || prev.get("status") != Some(&json!(status)) {
        let note = if status == "blocked" {
            or_str(record.get("blocked_reason"))
        } else {
            String::new()
        };
        history.push(json!({
            "at": now(), "by": or_str(record.get("updated_by")),
            "from": or_value(prev.get("status"), json!("")), "to": status, "note": note,
        }));
    }
    let keep = history.len().saturating_sub(100);
    record.insert("history".into(), Value::Array(history.split_off(keep)));
    set_warnings(record, warnings);
    Ok(())
}

pub fn task_overdue(task: &Record, today_: NaiveDate) -> bool {
    day_of(task.get("due_date")).is_some_and(|due| due < today_)
        && task.get("status") != Some(&json!("done"))
}

/// A task with its live overdue flag, days left and project code and name.
pub fn task_view(task: &Record, today_: NaiveDate, projects: &IndexMap<String, Record>) -> Record {
    let due = day_of(task.get("due_date"));
    let empty = Record::new();
    let project = projects
        .get(&or_str(task.get("project_id")))
        .unwrap_or(&empty);
    let mut out = task.clone();
    out.insert("overdue".into(), json!(task_overdue(task, today_)));
    out.insert(
        "days_left".into(),
        due.map_or(Value::Null, |d| json!((d - today_).num_days())),
    );
    out.insert(
        "project_code".into(),
        or_value(project.get("code"), json!("")),
    );
    out.insert(
        "project_name".into(),
        or_value(project.get("name"), json!("")),
    );
    out
}

/// Overdue first, then open tasks by due date, then done ones.
pub fn task_order(a: &Record, b: &Record) -> std::cmp::Ordering {
    let key = |t: &Record| {
        let rank = if truthy(t.get("overdue")) {
            0
        } else if t.get("status") == Some(&json!("done")) {
            2
        } else {
            1
        };
        let due = match t.get("due_date") {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => "9999".to_string(),
        };
        (rank, due, n(t.get("sequence")))
    };
    let (ka, kb) = (key(a), key(b));
    ka.0.cmp(&kb.0)
        .then_with(|| ka.1.cmp(&kb.1))
        .then_with(|| ka.2.partial_cmp(&kb.2).unwrap_or(std::cmp::Ordering::Equal))
}

/// Tasks assigned to this user: overdue first, then open by due date, then done in the last 14 days.
pub fn my_tasks(email: &str, today_: Option<NaiveDate>) -> AppResult<Vec<Record>> {
    let today_ = today_.unwrap_or_else(today);
    let me = email.to_lowercase();
    let projects = by_id(list("projects")?);
    let mut out = Vec::new();
    for t in list("tasks")? {
        if or_str(t.get("assignee")).to_lowercase() != me {
            continue;
        }
        if t.get("status") == Some(&json!("done"))
            && day_of(t.get("completed_at")).unwrap_or(today_) < today_ - Duration::days(14)
        {
            continue;
        }
        out.push(task_view(&t, today_, &projects));
    }
    out.sort_by(task_order);
    Ok(out)
}

/// Status (and checklist ticks) changed by the assignee or by someone who may edit the task.
pub fn set_task_status(
    record_id: &str,
    status: &str,
    note: &str,
    checklist: Option<&[bool]>,
    role: &str,
    email: &str,
) -> AppResult<Record> {
    let tasks = entity("tasks")?;
    if !TASK_STATUS.iter().any(|(k, _)| *k == status) {
        return Err(error("Choose one of the listed options"));
    }
    let record = records::get_record("tasks", record_id)?;
    let mine = or_str(record.get("assignee")).to_lowercase() == email.to_lowercase();
    if !(records::can_write(tasks, role, Some(&record), email) || mine) {
        return Err(AppError::http(
            403,
            "Only the person assigned or a project manager can change this task",
        ));
    }
    let mut data: Record = tasks
        .fields
        .iter()
        .filter(|f| !f.readonly)
        .map(|f| {
            (
                f.name.clone(),
                record.get(&f.name).cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    data.insert("status".into(), json!(status));
    if status == "blocked" {
        let given = py::truncate(py::strip(note), 300);
        let reason = if given.is_empty() {
            or_value(data.get("blocked_reason"), json!(""))
        } else {
            json!(given)
        };
        data.insert("blocked_reason".into(), reason);
    }
    if let Some(ticks) = checklist {
        let rows: Vec<Value> = match data.get("checklist") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        if ticks.len() != rows.len() {
            return Err(error(
                "The checklist changed in the meantime; reload the task",
            ));
        }
        let ticked: Vec<Value> = rows
            .iter()
            .zip(ticks)
            .map(|(r, done)| {
                let mut row = r.as_object().cloned().unwrap_or_default();
                row.insert("done".into(), json!(done));
                Value::Object(row)
            })
            .collect();
        data.insert("checklist".into(), Value::Array(ticked));
    }
    records::save("tasks", &data, email, Some(record_id), None)
}

/// Counts of a set of tasks.
pub fn task_summary(tasks: &[Record], today_: NaiveDate) -> Map<String, Value> {
    let open: Vec<&Record> = tasks
        .iter()
        .filter(|t| t.get("status") != Some(&json!("done")))
        .collect();
    let mut by_status = Map::new();
    for (k, _) in TASK_STATUS {
        let count = tasks
            .iter()
            .filter(|t| t.get("status") == Some(&json!(k)))
            .count();
        by_status.insert(k.into(), json!(count));
    }
    let mut out = Map::new();
    out.insert("open".into(), json!(open.len()));
    out.insert(
        "overdue".into(),
        json!(open.iter().filter(|t| task_overdue(t, today_)).count()),
    );
    out.insert(
        "blocked".into(),
        json!(open
            .iter()
            .filter(|t| t.get("status") == Some(&json!("blocked")))
            .count()),
    );
    out.insert("done".into(), json!(tasks.len() - open.len()));
    out.insert("by_status".into(), Value::Object(by_status));
    out
}

// --------------------------------------------------------------------------- field submissions

pub const SUB_STATES: [(&str, &str); 6] = [
    ("draft", "Not sent yet"),
    ("submitted", "Sent to the office"),
    ("acknowledged", "Acknowledged"),
    ("processing", "In processing"),
    ("done", "Done"),
    ("returned", "Returned for correction"),
];
pub const SUB_ACTIONS: [&str; 6] = [
    "submit",
    "acknowledge",
    "process",
    "done",
    "return",
    "reopen",
];

fn sub_next(action: &str) -> &'static str {
    match action {
        "submit" => "submitted",
        "acknowledge" => "acknowledged",
        "process" => "processing",
        "done" => "done",
        "return" => "returned",
        _ => "processing", // reopen
    }
}

/// The office (managers, administrators) receives every package; the laboratory those with samples.
pub fn is_recipient(record: &Record, role: &str) -> bool {
    role == "admin"
        || role == "manager"
        || (role == "lab" && truthy(record.get("samples_included")))
}

fn sender(record: &Record) -> String {
    or_str(record.get("created_by")).to_lowercase()
}

fn sub_state(record: &Record) -> Value {
    or_value(record.get("sub_status"), json!("draft"))
}

/// The steps this user can take on a package now.
pub fn submission_allowed(
    record: &Record,
    role: &str,
    email: &str,
) -> AppResult<Vec<&'static str>> {
    let state = sub_state(record);
    let state = state.as_str().unwrap_or("");
    let own = sender(record) == email.to_lowercase();
    let mut out = Vec::new();
    if matches!(state, "draft" | "returned") && (own || role == "admin") {
        out.push("submit");
    }
    let office = is_recipient(record, role) && !(own && role != "admin" && separation_on()?);
    if office {
        if state == "submitted" {
            out.extend(["acknowledge", "process"]);
        }
        if state == "acknowledged" {
            out.extend(["process", "done"]);
        }
        if state == "processing" {
            out.push("done");
        }
        if matches!(state, "submitted" | "acknowledged" | "processing") {
            out.push("return");
        }
        if state == "done" && matches!(role, "admin" | "manager") {
            out.push("reopen");
        }
    }
    Ok(out)
}

fn package_size(record: &Record) -> usize {
    list_len(record, "boreholes")
        + list_len(record, "worksheets")
        + list_len(record, "cpt_tests")
        + usize::from(truthy(record.get("daily_report_id")))
        + list_len(record, "files")
}

/// One step of a package (`FlowError` → `AppError::Conflict`, answered 409).
pub fn submission_act(
    record_id: &str,
    action: &str,
    note: &str,
    role: &str,
    email: &str,
) -> AppResult<Record> {
    let subs = entity("field_submissions")?;
    if !SUB_ACTIONS.contains(&action) {
        return Err(AppError::Conflict("Unknown step".into()));
    }
    let note = py::truncate(py::strip(note), 1000);
    docstore::with_lock(&records::lock_name("field_submissions"), || {
        let mut record = records::get_record("field_submissions", record_id)?;
        if !records::can_see(subs, role, &record, email) {
            return Err(AppError::NotFound);
        }
        if !submission_allowed(&record, role, email)?.contains(&action) {
            return Err(AppError::Conflict(
                "You cannot take this step on this package now".into(),
            ));
        }
        if matches!(action, "return" | "reopen") && note.is_empty() {
            return Err(AppError::Conflict("Write the reason in the note".into()));
        }
        if action == "submit" && package_size(&record) == 0 {
            return Err(AppError::Conflict(
                "Add the daily report, worksheets, logs or files of the day before sending".into(),
            ));
        }
        let state = sub_state(&record);
        let new = sub_next(action);
        let mut history: Vec<Value> = match record.get("sub_history") {
            Some(Value::Array(h)) => h.clone(),
            _ => Vec::new(),
        };
        history.push(json!({
            "action": action, "from": state, "to": new, "by": email, "role": role, "note": note,
            "at": now(),
        }));
        record.insert("sub_status".into(), json!(new));
        let submits = history
            .iter()
            .filter(|h| h.get("action") == Some(&json!("submit")))
            .count();
        let keep = history.len().saturating_sub(200);
        record.insert("sub_history".into(), Value::Array(history.split_off(keep)));
        if action == "submit" {
            record.insert("submitted_at".into(), json!(now()));
            record.insert("resubmissions".into(), json!(submits as f64 - 1.0));
        }
        if action == "done" {
            record.insert("done_at".into(), json!(now()));
        }
        record.insert("updated_at".into(), json!(now()));
        record.insert("updated_by".into(), json!(email));
        records::write_record("field_submissions", &record)?;
        Ok(record)
    })
}

/// Lock hook of field submissions: a sent package is kept with its history.
pub fn submission_lock(record: &Record, _role: &str, action: &str) -> AppResult<Option<String>> {
    let state = sub_state(record);
    let state = state.as_str().unwrap_or("");
    if action == "delete" && state != "draft" {
        return Ok(Some(
            "A package sent to the office is kept with its history and cannot be deleted".into(),
        ));
    }
    if action == "edit" && !matches!(state, "draft" | "returned") {
        return Ok(Some(
            "This package was sent to the office; it can be changed only when the office returns it"
                .into(),
        ));
    }
    Ok(None)
}

/// Compute hook of field submissions.
pub fn compute_submission(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    record.entry("sub_status").or_insert_with(|| json!("draft"));
    record.entry("sub_history").or_insert_with(|| json!([]));
    let day = or_str(record.get("date"));
    let project = or_str(record.get("project_id"));
    let acts = by_id(list("field_activities")?);
    let mut seen: HashSet<String> = HashSet::new();
    for row in rows(record, "worksheets") {
        let Some(a) = acts.get(&or_str(row.get("activity_id"))) else {
            continue;
        };
        let id = pystr(a.get("id"));
        if !seen.insert(id) {
            return Err(error("The same worksheet is listed twice"));
        }
        if !project.is_empty()
            && truthy(a.get("project_id"))
            && a.get("project_id") != Some(&json!(project))
        {
            warn(
                &mut warnings,
                "{code} belongs to another project",
                json!({"code": or_value(a.get("code"), json!(""))}),
            );
        }
        if !day.is_empty() && truthy(a.get("date")) && a.get("date") != Some(&json!(day)) {
            warn(
                &mut warnings,
                "{code} is dated {date}, not the day of this package",
                json!({"code": or_value(a.get("code"), json!("")), "date": a.get("date")}),
            );
        }
    }
    match acts.get(&or_str(record.get("daily_report_id"))) {
        Some(report) => {
            if report.get("method") != Some(&json!("daily_report")) {
                warn(
                    &mut warnings,
                    "The chosen daily report is not a daily report worksheet",
                    json!({}),
                );
            } else if !day.is_empty()
                && truthy(report.get("date"))
                && report.get("date") != Some(&json!(day))
            {
                warn(
                    &mut warnings,
                    "The daily report is dated {date}, not the day of this package",
                    json!({"date": report.get("date")}),
                );
            }
        }
        None => {
            let state = record.get("sub_status");
            if state == Some(&json!("draft")) || state == Some(&json!("returned")) {
                warn(&mut warnings, "No daily report in this package", json!({}));
            }
        }
    }
    let cpts = by_id(list("cpt")?);
    for row in rows(record, "cpt_tests") {
        if let Some(c) = cpts.get(&or_str(row.get("cpt_id"))) {
            if !c.is_empty()
                && !day.is_empty()
                && truthy(c.get("date"))
                && c.get("date") != Some(&json!(day))
            {
                warn(
                    &mut warnings,
                    "{code} is dated {date}, not the day of this package",
                    json!({"code": or_value(c.get("test_id"), json!("")), "date": c.get("date")}),
                );
            }
        }
    }
    let holes: Vec<String> = rows(record, "boreholes")
        .iter()
        .map(|r| py::strip(&or_str(r.get("borehole_id"))).to_string())
        .filter(|h| !h.is_empty())
        .collect();
    let distinct: HashSet<String> = holes.iter().map(|h| h.to_lowercase()).collect();
    if distinct.len() != holes.len() {
        return Err(error("The same borehole is listed twice"));
    }
    if truthy(record.get("samples_included"))
        && !truthy(record.get("sample_count"))
        && !truthy(record.get("sample_note"))
    {
        warn(
            &mut warnings,
            "Say how many samples were sent and how",
            json!({}),
        );
    }
    let recipients = if truthy(record.get("samples_included")) {
        "office_lab"
    } else {
        "office"
    };
    record.insert("recipients".into(), json!(recipients));
    let size = package_size(record) as f64;
    record.insert("item_count".into(), json!(size));
    set_warnings(record, warnings);
    Ok(())
}

/// Packages waiting for this user: to handle in the office or laboratory, or returned to the sender.
pub fn submission_inbox(role: &str, email: &str) -> AppResult<Vec<Value>> {
    let subs = entity("field_submissions")?;
    if !records::can_read(subs, role) {
        return Ok(Vec::new());
    }
    let me = email.to_lowercase();
    let projects = by_id(list("projects")?);
    let empty = Record::new();
    let mut out: Vec<Value> = Vec::new();
    for r in list("field_submissions")? {
        if !records::can_see(subs, role, &r, email) {
            continue;
        }
        let state = sub_state(&r);
        let s = state.as_str().unwrap_or("");
        let acts = submission_allowed(&r, role, email)?;
        let waiting = (matches!(s, "submitted" | "acknowledged" | "processing")
            && acts
                .iter()
                .any(|a| matches!(*a, "acknowledge" | "process" | "done")))
            || (s == "returned" && sender(&r) == me);
        if !waiting {
            continue;
        }
        let last = match r.get("sub_history") {
            Some(Value::Array(h)) if !h.is_empty() => h[h.len() - 1].as_object().cloned(),
            _ => None,
        }
        .unwrap_or_default();
        let project = projects.get(&or_str(r.get("project_id"))).unwrap_or(&empty);
        let label = format!(
            "{} {}",
            or_str(project.get("code")),
            or_str(project.get("name"))
        );
        let since = match last.get("at") {
            Some(v) if py::truthy(v) => v.clone(),
            _ => r.get("updated_at").cloned().unwrap_or(Value::Null),
        };
        let items = n(r.get("item_count"));
        out.push(json!({
            "id": r.get("id"), "number": or_value(r.get("number"), json!("")),
            "date": or_value(r.get("date"), json!("")), "state": state,
            "project": py::strip(&label), "by": or_value(r.get("created_by"), json!("")),
            "samples": truthy(r.get("samples_included")), "since": since,
            "note": or_value(last.get("note"), json!("")),
            "items": if items.is_finite() { items.trunc() as i64 } else { 0 },
        }));
    }
    out.sort_by_key(|x| or_str(x.get("since")));
    Ok(out)
}

/// A user's field records of one day, to pick from when building a package. Field users see their own.
pub fn day_records(day: &str, project_id: &str, role: &str, email: &str) -> AppResult<Value> {
    let me = email.to_lowercase();
    let own_only = !matches!(role, "admin" | "manager");
    let projects = by_id(list("projects")?);
    let project_name = projects
        .get(project_id)
        .map(|p| py::strip(&or_str(p.get("name"))).to_lowercase())
        .unwrap_or_default();
    let keep = |r: &Record| {
        if own_only && or_str(r.get("created_by")).to_lowercase() != me {
            return false;
        }
        (project_id.is_empty() || r.get("project_id") == Some(&json!(project_id)))
            && or_str(r.get("date")) == day
    };
    let readable = |name: &str| entities::get(name).is_some_and(|e| records::can_read(e, role));
    let acts: Vec<Record> = if readable("field_activities") {
        list("field_activities")?
            .into_iter()
            .filter(|r| keep(r))
            .collect()
    } else {
        Vec::new()
    };
    let cpts: Vec<Record> = if readable("cpt") {
        list("cpt")?.into_iter().filter(|r| keep(r)).collect()
    } else {
        Vec::new()
    };
    let reports = match hooks::LOAD_REPORTS {
        Some(load) => load()?,
        None => Vec::new(),
    };
    let mut logs = Vec::new();
    for row in reports {
        let start = or_str(row.get("StartDate"));
        let end = match row.get("EndDate") {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => start.clone(),
        };
        let end = if end.is_empty() { start.clone() } else { end };
        if !(!start.is_empty() && start.as_str() <= day && day <= end.as_str()) {
            continue;
        }
        if own_only && or_str(row.get("SubmittedBy")).to_lowercase() != me {
            continue;
        }
        if !project_name.is_empty()
            && py::strip(&or_str(row.get("ProjectName"))).to_lowercase() != project_name
        {
            continue;
        }
        logs.push(json!({
            "borehole_id": row.get("BoreholeID"), "site": or_value(row.get("SiteName"), json!("")),
            "depth": or_value(row.get("FinalDepth_m"), json!("")),
        }));
    }
    let is_report = |a: &Record| a.get("method") == Some(&json!("daily_report"));
    Ok(json!({
        "daily_reports": acts.iter().filter(|a| is_report(a))
            .map(|a| json!({"id": a.get("id"), "code": a.get("code"), "method": a.get("method")}))
            .collect::<Vec<_>>(),
        "worksheets": acts.iter().filter(|a| !is_report(a))
            .map(|a| json!({"id": a.get("id"), "code": a.get("code"), "method": a.get("method"),
                            "summary": or_value(a.get("summary"), json!(""))}))
            .collect::<Vec<_>>(),
        "cpt": cpts.iter()
            .map(|c| json!({"id": c.get("id"), "code": c.get("test_id"), "depth": c.get("final_depth")}))
            .collect::<Vec<_>>(),
        "logs": logs,
    }))
}

// --------------------------------------------------------------------------- crew roster

fn compliance_rank(state: &str) -> i32 {
    match state {
        "ok" => 0,
        "expiring" => 1,
        "missing" => 2,
        _ => 3, // expired
    }
}

fn expiry_state(until: Option<NaiveDate>, today_: NaiveDate, warn_days: i64) -> &'static str {
    match until {
        None => "missing",
        Some(u) if u < today_ => "expired",
        Some(u) if (u - today_).num_days() <= warn_days => "expiring",
        Some(_) => "ok",
    }
}

/// Status, man-days and document checks of one person's deployment on a date.
pub fn deployment_figures(record: &Record, today_: NaiveDate, cfg: &Settings) -> Record {
    let (start, end) = (
        day_of(record.get("deploy_start")),
        day_of(record.get("deploy_end")),
    );
    let status = match (start, end) {
        (None, _) => "planned",
        (Some(s), _) if s > today_ => "planned",
        (_, Some(e)) if e < today_ => "finished",
        _ => "on_site",
    };
    let last = end.map_or(today_, |e| e.min(today_));
    let man_days = match start {
        Some(s) if last >= s => (last - s).num_days() + 1,
        _ => 0,
    };
    let planned = match (start, end) {
        (Some(s), Some(e)) if e >= s => Some((e - s).num_days() + 1),
        _ => None,
    };
    let rate = opt_num(record.get("daily_rate"));
    let warn_days = if cfg.crew_warning_days == 0 {
        14
    } else {
        cfg.crew_warning_days
    };
    let valid_months = if cfg.induction_valid_months == 0 {
        12
    } else {
        cfg.induction_valid_months
    };
    let medical_until = day_of(record.get("medical_expiry"));
    let induction = day_of(record.get("induction_date"));
    let induction_until = induction.map(|d| add_months(d, valid_months));
    let medical = expiry_state(medical_until, today_, warn_days);
    let induct = expiry_state(induction_until, today_, warn_days);
    let date_of = |d: Option<NaiveDate>| d.map(iso).unwrap_or_default();
    let mut warnings = Vec::new();
    let active = status != "finished";
    if active {
        match medical {
            "missing" => warn(&mut warnings, "No medical clearance on record", json!({})),
            "expired" => warn(
                &mut warnings,
                "Medical clearance expired on {date}",
                json!({"date": date_of(medical_until)}),
            ),
            "expiring" => warn(
                &mut warnings,
                "Medical clearance expires on {date}",
                json!({"date": date_of(medical_until)}),
            ),
            _ => {}
        }
        match induct {
            "missing" => warn(&mut warnings, "No safety induction on record", json!({})),
            "expired" => warn(
                &mut warnings,
                "Safety induction expired on {date}: repeat it before work",
                json!({"date": date_of(induction_until)}),
            ),
            "expiring" => warn(
                &mut warnings,
                "Safety induction expires on {date}",
                json!({"date": date_of(induction_until)}),
            ),
            _ => {}
        }
        if let (Some(m), Some(e)) = (medical_until, end) {
            if medical == "ok" && m < e {
                warn(
                    &mut warnings,
                    "Medical clearance ends on {date}, before the deployment ends",
                    json!({"date": iso(m)}),
                );
            }
        }
        if let (Some(i), Some(s)) = (induction, start) {
            if i > s {
                warn(
                    &mut warnings,
                    "Safety induction is after the deployment starts",
                    json!({}),
                );
            }
        }
        if py::strip(&or_str(record.get("emergency_phone"))).is_empty() {
            warn(&mut warnings, "No emergency contact phone", json!({}));
        }
    }
    let compliance = if !active {
        "ok"
    } else if compliance_rank(induct) > compliance_rank(medical) {
        induct
    } else {
        medical
    };
    let cost = rate.map(|r| py_round(man_days as f64 * r, 0));
    let out = json!({
        "deployment_status": status, "man_days": man_days as f64,
        "planned_man_days": planned.map(|p| p as f64),
        "cost_to_date": cost,
        "induction_valid_until": date_of(induction_until),
        "medical_state": medical, "induction_state": induct, "compliance": compliance,
        "warnings": warnings,
    });
    match out {
        Value::Object(m) => m,
        _ => Record::new(),
    }
}

/// Compute hook of crew deployments.
pub fn compute_deployment(record: &mut Record) -> AppResult<()> {
    if let (Some(s), Some(e)) = (
        day_of(record.get("deploy_start")),
        day_of(record.get("deploy_end")),
    ) {
        if e < s {
            return Err(error("The deployment ends before it starts"));
        }
    }
    let mut figs = deployment_figures(record, today(), &settings()?);
    for key in [
        "deployment_status",
        "man_days",
        "planned_man_days",
        "cost_to_date",
        "induction_valid_until",
        "compliance",
    ] {
        record.insert(key.into(), figs.get(key).cloned().unwrap_or(Value::Null));
    }
    let warnings = match figs.shift_remove("warnings") {
        Some(Value::Array(w)) => w,
        _ => Vec::new(),
    };
    set_warnings(record, warnings);
    Ok(())
}

fn has_warnings(row: &Record) -> bool {
    truthy(row.get("warnings"))
}

/// Live roster with man-days per project; daily rates and costs only for management and finance.
pub fn roster(
    role: &str,
    email: &str,
    project_id: &str,
    today_: Option<NaiveDate>,
) -> AppResult<Value> {
    let today_ = today_.unwrap_or_else(today);
    let cfg = settings()?;
    let crew = entity("crew_deployments")?;
    let money = MANAGEMENT.contains(&role);
    let projects = by_id(list("projects")?);
    let mut rows: Vec<Record> = Vec::new();
    for r in list("crew_deployments")? {
        if !records::can_see(crew, role, &r, email)
            || (!project_id.is_empty() && r.get("project_id") != Some(&json!(project_id)))
        {
            continue;
        }
        let figs = deployment_figures(&r, today_, &cfg);
        let mut row = records::for_viewer(crew, &r, role);
        for (k, v) in &figs {
            if k != "cost_to_date" {
                row.insert(k.clone(), v.clone());
            }
        }
        let count = figs
            .get("warnings")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        row.insert("warning_count".into(), json!(count as f64));
        if money {
            row.insert(
                "cost_to_date".into(),
                figs.get("cost_to_date").cloned().unwrap_or(Value::Null),
            );
        }
        rows.push(row);
    }
    let status_rank = |r: &Record| match r.get("deployment_status").and_then(Value::as_str) {
        Some("on_site") => 0,
        Some("planned") => 1,
        _ => 2,
    };
    rows.sort_by(|a, b| {
        (
            pystr(a.get("project_id")),
            status_rank(a),
            pystr(a.get("position")),
            pystr(a.get("person_name")),
        )
            .cmp(&(
                pystr(b.get("project_id")),
                status_rank(b),
                pystr(b.get("position")),
                pystr(b.get("person_name")),
            ))
    });
    struct Sum {
        code: Value,
        name: Value,
        people: i64,
        on_site: i64,
        planned: i64,
        man_days: f64,
        planned_man_days: f64,
        warnings: i64,
        cost: f64,
    }
    let empty = Record::new();
    let mut by_project: IndexMap<String, Sum> = IndexMap::new();
    let status_is = |r: &Record, s: &str| r.get("deployment_status") == Some(&json!(s));
    for r in &rows {
        let pid = or_str(r.get("project_id"));
        let p = projects.get(&pid).unwrap_or(&empty);
        let s = by_project.entry(pid).or_insert_with(|| Sum {
            code: or_value(p.get("code"), json!("")),
            name: or_value(p.get("name"), json!("")),
            people: 0,
            on_site: 0,
            planned: 0,
            man_days: 0.0,
            planned_man_days: 0.0,
            warnings: 0,
            cost: 0.0,
        });
        s.people += 1;
        s.on_site += i64::from(status_is(r, "on_site"));
        s.planned += i64::from(status_is(r, "planned"));
        s.man_days += n(r.get("man_days"));
        s.planned_man_days += n(r.get("planned_man_days"));
        s.warnings += i64::from(has_warnings(r));
        if money {
            s.cost += n(r.get("cost_to_date"));
        }
    }
    let mut summaries: Vec<(String, Value)> = by_project
        .into_iter()
        .map(|(pid, s)| {
            let mut m = Map::new();
            m.insert("project_id".into(), json!(pid));
            m.insert("code".into(), s.code.clone());
            m.insert("name".into(), s.name);
            m.insert("people".into(), json!(s.people));
            m.insert("on_site".into(), json!(s.on_site));
            m.insert("planned".into(), json!(s.planned));
            m.insert("man_days".into(), json!(s.man_days));
            m.insert("planned_man_days".into(), json!(s.planned_man_days));
            m.insert("warnings".into(), json!(s.warnings));
            if money {
                m.insert("cost_to_date".into(), json!(s.cost));
            }
            (py::str_of(&s.code), Value::Object(m))
        })
        .collect();
    summaries.sort_by(|a, b| a.0.cmp(&b.0));
    let man_days: Vec<f64> = rows.iter().map(|r| n(r.get("man_days"))).collect();
    let total_man_days = if man_days.is_empty() {
        json!(0)
    } else {
        json!(py_sum(&man_days))
    };
    let totals = json!({
        "people": rows.len(),
        "on_site": rows.iter().filter(|r| status_is(r, "on_site")).count(),
        "man_days": total_man_days,
        "with_warnings": rows.iter().filter(|r| has_warnings(r)).count(),
        "expired": rows.iter()
            .filter(|r| r.get("compliance") == Some(&json!("expired")) && !status_is(r, "finished"))
            .count(),
    });
    Ok(json!({
        "as_of": iso(today_),
        "rows": rows,
        "projects": summaries.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "totals": totals,
    }))
}

// --------------------------------------------------------------------------- laboratory work orders

pub const LWO_STATUS: [(&str, &str); 6] = [
    ("received", "Received"),
    ("in_testing", "In testing"),
    ("awaiting_review", "Awaiting review"),
    ("ready", "Authorised, ready to report"),
    ("reported", "Reported"),
    ("cancelled", "Cancelled"),
];

/// Share of a test's work done at each stage, for the progress bar.
pub fn test_progress(test: &Record) -> f64 {
    let status = test.get("status");
    if status == Some(&json!("done")) && truthy(test.get("authorised")) {
        return 1.0;
    }
    match status.and_then(Value::as_str) {
        Some("received") => 0.1,
        Some("testing") => 0.5,
        Some("done") => 0.8,
        _ => 0.0,
    }
}

fn is_done(t: &Record) -> bool {
    t.get("status") == Some(&json!("done"))
}

/// Laboratory tests by id.
pub type Tests = IndexMap<String, Record>;

/// Status, progress, due date and turnaround of a laboratory work order from its linked tests.
pub fn order_state(order: &Record, tests: &Tests, cfg: &Settings, today_: NaiveDate) -> Record {
    let basis = if cfg.lab_sla_basis.is_empty() {
        "working".to_string()
    } else {
        cfg.lab_sla_basis.clone()
    };
    let basis = basis.as_str();
    let linked: Vec<&Record> = rows(order, "tests")
        .iter()
        .filter_map(|r| r.get("lab_test_id").and_then(Value::as_str))
        .filter_map(|id| tests.get(id))
        .collect();
    let received = day_of(order.get("received"));
    let reported = day_of(order.get("reported_on"));
    let sla = linked
        .iter()
        .map(|t| sla_days(&or_str(t.get("test_type")), cfg))
        .max();
    let agreed = day_of(order.get("agreed_due"));
    let due = agreed.or(match (received, sla) {
        (Some(r), Some(s)) => Some(add_days(r, s, basis)),
        _ => None,
    });
    let done = linked.iter().filter(|t| is_done(t)).count();
    let authorised = linked
        .iter()
        .filter(|t| is_done(t) && truthy(t.get("authorised")))
        .count();
    let status = if truthy(order.get("cancelled")) {
        "cancelled"
    } else if reported.is_some() {
        "reported"
    } else if !linked.is_empty() && authorised == linked.len() {
        "ready"
    } else if !linked.is_empty() && done == linked.len() {
        "awaiting_review"
    } else if linked.iter().any(|t| {
        matches!(
            t.get("status").and_then(Value::as_str),
            Some("testing" | "done")
        )
    }) {
        "in_testing"
    } else {
        "received"
    };
    let progress = if status == "reported" {
        100.0
    } else if linked.is_empty() {
        0.0
    } else {
        let total = py_sum(&linked.iter().map(|t| test_progress(t)).collect::<Vec<_>>());
        py_round(total / linked.len() as f64 * 100.0, 1)
    };
    let turnaround = match (received, reported) {
        (Some(a), Some(b)) => Some(days_between(a, b, basis)),
        _ => None,
    };
    let end = reported.unwrap_or(today_);
    let open = !matches!(status, "reported" | "cancelled");
    let late = match due {
        Some(d) if end > d && status != "cancelled" => days_between(d, end, basis),
        _ => 0,
    };
    let mut by_cat: IndexMap<&str, [i64; 3]> = IndexMap::new();
    for t in &linked {
        let c = by_cat
            .entry(test_category(&or_str(t.get("test_type"))))
            .or_insert([0; 3]);
        c[0] += 1;
        c[1] += i64::from(is_done(t));
        c[2] += i64::from(is_done(t) && truthy(t.get("authorised")));
    }
    let by_category: Map<String, Value> = by_cat
        .into_iter()
        .map(|(k, c)| {
            (
                k.to_string(),
                json!({"tests": c[0], "done": c[1], "authorised": c[2]}),
            )
        })
        .collect();
    let on_time = match (reported, due) {
        (Some(r), Some(d)) => {
            if r <= d {
                "yes"
            } else {
                "no"
            }
        }
        _ => "",
    };
    let out = json!({
        "status": status, "sla_days": sla.map(|s| s as f64),
        "due_date": due.map(iso).unwrap_or_default(),
        "progress_pct": progress, "test_count": linked.len() as f64, "tests_done": done as f64,
        "tests_authorised": authorised as f64,
        "turnaround_days": turnaround.map(|t| t as f64),
        "on_time": on_time,
        "overdue": open && due.is_some_and(|d| today_ > d),
        "days_late": late as f64,
        "days_left": if open { due.map(|d| days_between(today_, d, basis) as f64) } else { None },
        "by_category": by_category, "basis": basis,
    });
    match out {
        Value::Object(m) => m,
        _ => Record::new(),
    }
}

/// Compute hook of laboratory work orders (`tests`: the laboratory tests, read when `None`).
pub fn compute_lab_order(record: &mut Record, tests: Option<&Tests>) -> AppResult<()> {
    let mut warnings = Vec::new();
    let (received, reported) = (
        day_of(record.get("received")),
        day_of(record.get("reported_on")),
    );
    if let (Some(a), Some(b)) = (received, reported) {
        if b < a {
            return Err(error("Reported on is before received on"));
        }
    }
    let ids: Vec<Value> = rows(record, "tests")
        .iter()
        .map(|r| r.get("lab_test_id").cloned().unwrap_or(Value::Null))
        .collect();
    let distinct: HashSet<String> = ids.iter().map(Value::to_string).collect();
    if distinct.len() != ids.len() {
        return Err(error("The same laboratory test is listed twice"));
    }
    let loaded;
    let tests = match tests {
        Some(t) => t,
        None => {
            loaded = by_id(list("lab_tests")?);
            &loaded
        }
    };
    let project = record.get("project_id").cloned().unwrap_or(Value::Null);
    if py::truthy(&project) && !truthy(record.get("client_id")) {
        if let Some(p) = list("projects")?
            .into_iter()
            .find(|x| x.get("id") == Some(&project))
        {
            record.insert("client_id".into(), or_value(p.get("client_id"), json!("")));
        }
    }
    let cfg = settings()?;
    let state = order_state(record, tests, &cfg, today());
    for key in [
        "status",
        "sla_days",
        "due_date",
        "progress_pct",
        "test_count",
        "tests_done",
        "tests_authorised",
        "turnaround_days",
        "on_time",
        "by_category",
    ] {
        record.insert(key.into(), state.get(key).cloned().unwrap_or(Value::Null));
    }
    let linked: Vec<&Record> = ids
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|i| tests.get(i))
        .collect();
    if ids.is_empty() && !truthy(record.get("cancelled")) {
        warn(
            &mut warnings,
            "Link the laboratory tests of this work order",
            json!({}),
        );
    }
    let own_id = record.get("id").cloned();
    let others: Vec<Record> = list("lab_work_orders")?
        .into_iter()
        .filter(|o| o.get("id").cloned() != own_id && !truthy(o.get("cancelled")))
        .collect();
    for t in &linked {
        let sample = format!(
            "{} {}",
            pystr(t.get("borehole_id")),
            pystr(t.get("sample_ref"))
        );
        if py::truthy(&project)
            && truthy(t.get("project_id"))
            && t.get("project_id") != Some(&project)
        {
            warn(
                &mut warnings,
                "{sample} belongs to another project",
                json!({"sample": sample}),
            );
        }
        for o in &others {
            if rows(o, "tests")
                .iter()
                .any(|r| r.get("lab_test_id") == t.get("id"))
            {
                warn(
                    &mut warnings,
                    "{sample} {test} is also on work order {number}",
                    json!({"sample": sample, "test": or_value(t.get("test_type"), json!("")),
                           "number": or_value(o.get("number"), json!(""))}),
                );
            }
        }
    }
    let authorised = state
        .get("tests_authorised")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if reported.is_some() && linked.len() as f64 != authorised {
        if lab_authorisation_mode()? == "require" {
            return Err(error(
                "Every test must be done and its results authorised before the work order is reported",
            ));
        }
        warn(
            &mut warnings,
            "Reported before every test was done and authorised (ISO/IEC 17025 7.8.1.1)",
            json!({}),
        );
    }
    if truthy(state.get("overdue")) {
        warn(
            &mut warnings,
            "Past the due date {date}",
            json!({"date": state.get("due_date")}),
        );
    }
    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
    if !truthy(record.get("technician")) && matches!(status, "received" | "in_testing") {
        warn(&mut warnings, "No technician assigned", json!({}));
    }
    set_warnings(record, warnings);
    Ok(())
}

/// Compute hook of laboratory work orders: orders made by hand are marked so, then computed.
pub fn compute_work_order(record: &mut Record) -> AppResult<()> {
    record.entry("source").or_insert_with(|| json!("manual"));
    compute_lab_order(record, None)
}

/// Compute hook of laboratory tests (after the others): recomputes the work orders that list the
/// saved test (status, progress).
pub fn refresh_orders_for_test(test: &mut Record) -> AppResult<()> {
    let test_id = or_str(test.get("id"));
    if test_id.is_empty() {
        return Ok(());
    }
    let orders: Vec<Record> = list("lab_work_orders")?
        .into_iter()
        .filter(|o| {
            rows(o, "tests")
                .iter()
                .any(|r| r.get("lab_test_id") == Some(&json!(test_id)))
        })
        .collect();
    if orders.is_empty() {
        return Ok(());
    }
    let mut tests = by_id(list("lab_tests")?);
    tests.insert(test_id, test.clone());
    docstore::with_lock(&records::lock_name("lab_work_orders"), || {
        for mut o in orders {
            match compute_lab_order(&mut o, Some(&tests)) {
                Ok(()) => {}
                Err(AppError::Invalid(_)) => continue,
                Err(e) => return Err(e),
            }
            records::write_record("lab_work_orders", &o)?;
        }
        Ok(())
    })
}

/// Work orders with their live state, the KPIs and the test queue by category.
pub fn lab_board(role: &str, email: &str, today_: Option<NaiveDate>) -> AppResult<Value> {
    let today_ = today_.unwrap_or_else(today);
    let cfg = settings()?;
    let tests = by_id(list("lab_tests")?);
    let lwo = entity("lab_work_orders")?;
    let orders: Vec<Record> = list("lab_work_orders")?
        .into_iter()
        .filter(|o| records::can_see(lwo, role, o, email))
        .collect();
    let mut states: Vec<Record> = Vec::new();
    let mut order_of: HashMap<String, Value> = HashMap::new();
    for o in &orders {
        let s = order_state(o, &tests, &cfg, today_);
        let mut st = Record::new();
        st.insert("id".into(), o.get("id").cloned().unwrap_or(Value::Null));
        st.insert("number".into(), or_value(o.get("number"), json!("")));
        st.insert(
            "project_id".into(),
            or_value(o.get("project_id"), json!("")),
        );
        st.insert(
            "priority".into(),
            or_value(o.get("priority"), json!("normal")),
        );
        st.insert(
            "technician".into(),
            or_value(o.get("technician"), json!("")),
        );
        st.insert("received".into(), or_value(o.get("received"), json!("")));
        st.insert(
            "reported_on".into(),
            or_value(o.get("reported_on"), json!("")),
        );
        for (k, v) in &s {
            st.insert(k.clone(), v.clone());
        }
        if !truthy(o.get("cancelled")) {
            for r in rows(o, "tests") {
                order_of
                    .entry(pystr(r.get("lab_test_id")))
                    .or_insert_with(|| {
                        json!({"id": o.get("id"), "number": or_value(o.get("number"), json!("")),
                           "due_date": s.get("due_date"),
                           "priority": or_value(o.get("priority"), json!("normal"))})
                    });
            }
        }
        states.push(st);
    }
    let mut queue: IndexMap<&str, Vec<Value>> = LAB_CATEGORIES
        .iter()
        .map(|(k, _, _)| (*k, Vec::new()))
        .collect();
    for t in tests.values() {
        let pending = !is_done(t) || !truthy(t.get("authorised"));
        if !pending {
            continue;
        }
        let tid = pystr(t.get("id"));
        let wo = order_of.get(&tid);
        let due_date = wo
            .and_then(|w| w.get("due_date"))
            .cloned()
            .unwrap_or(json!(""));
        let due = wo.and_then(|w| day_of(w.get("due_date")));
        let stage = if is_done(t) {
            "review".to_string()
        } else {
            or_str(t.get("status"))
        };
        let item = json!({
            "id": t.get("id"), "borehole_id": or_value(t.get("borehole_id"), json!("")),
            "sample_ref": or_value(t.get("sample_ref"), json!("")),
            "test_type": or_value(t.get("test_type"), json!("")),
            "status": or_value(t.get("status"), json!("")), "authorised": truthy(t.get("authorised")),
            "stage": stage, "order": wo, "due_date": due_date,
            "overdue": due.is_some_and(|d| d < today_),
            "technician": or_value(t.get("technician"), json!("")),
        });
        if let Some(items) = queue.get_mut(test_category(&or_str(t.get("test_type")))) {
            items.push(item);
        }
    }
    for items in queue.values_mut() {
        items.sort_by_key(|x| {
            (
                if truthy(x.get("overdue")) { 0 } else { 1 },
                match x.get("due_date") {
                    Some(v) if py::truthy(v) => py::str_of(v),
                    _ => "9999".to_string(),
                },
                py::str_of(x.get("borehole_id").unwrap_or(&Value::Null)),
                py::str_of(x.get("sample_ref").unwrap_or(&Value::Null)),
            )
        });
    }
    let mut unassigned: Vec<&Record> = tests
        .values()
        .filter(|t| !order_of.contains_key(&pystr(t.get("id"))) && !is_done(t))
        .collect();
    unassigned.sort_by(|a, b| {
        let ka = (or_str(a.get("project_id")), pystr(a.get("borehole_id")));
        let kb = (or_str(b.get("project_id")), pystr(b.get("borehole_id")));
        ka.cmp(&kb).then_with(|| {
            n(a.get("depth_top"))
                .partial_cmp(&n(b.get("depth_top")))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    let kpis = lab_kpis(&states, today_, 12);
    let mut sla = Map::new();
    for (i, (k, _, _)) in LAB_CATEGORIES.iter().enumerate() {
        sla.insert((*k).into(), json!(cfg.sla[i]));
    }
    Ok(json!({
        "as_of": iso(today_), "orders": states, "kpis": kpis,
        "queue": queue.iter().filter(|(_, items)| !items.is_empty())
            .map(|(k, items)| json!({"category": k, "label": category_label(k), "items": items}))
            .collect::<Vec<_>>(),
        "unassigned": unassigned.iter().map(|t| json!({
            "id": t.get("id"), "project_id": or_value(t.get("project_id"), json!("")),
            "borehole_id": or_value(t.get("borehole_id"), json!("")),
            "sample_ref": or_value(t.get("sample_ref"), json!("")), "depth_top": t.get("depth_top"),
            "test_type": or_value(t.get("test_type"), json!("")),
            "status": or_value(t.get("status"), json!("")),
            "category": test_category(&or_str(t.get("test_type"))),
        })).collect::<Vec<_>>(),
        "sla": sla, "basis": cfg.lab_sla_basis,
    }))
}

/// Average turnaround and on-time share of the orders reported in the last `months` months; open,
/// overdue and awaiting-review counts now.
pub fn lab_kpis(states: &[Record], today_: NaiveDate, months: i64) -> Value {
    let since = add_months(today_, -months);
    let status_is = |s: &Record, v: &str| s.get("status") == Some(&json!(v));
    let reported: Vec<&Record> = states
        .iter()
        .filter(|s| {
            status_is(s, "reported")
                && !matches!(s.get("turnaround_days"), None | Some(Value::Null))
                && day_of(s.get("reported_on")).unwrap_or(today_) >= since
        })
        .collect();
    let timed: Vec<&&Record> = reported
        .iter()
        .filter(|s| truthy(s.get("on_time")))
        .collect();
    let open: Vec<&Record> = states
        .iter()
        .filter(|s| !status_is(s, "reported") && !status_is(s, "cancelled"))
        .collect();
    let average = if reported.is_empty() {
        Value::Null
    } else {
        let days: Vec<f64> = reported
            .iter()
            .map(|s| n(s.get("turnaround_days")))
            .collect();
        json!(py_round(py_sum(&days) / reported.len() as f64, 1))
    };
    let on_time = if timed.is_empty() {
        Value::Null
    } else {
        let yes = timed
            .iter()
            .filter(|s| s.get("on_time") == Some(&json!("yes")))
            .count();
        json!(py_round(yes as f64 / timed.len() as f64 * 100.0, 1))
    };
    json!({
        "reported": reported.len(), "average_turnaround_days": average, "on_time_pct": on_time,
        "open": open.len(), "overdue": open.iter().filter(|s| truthy(s.get("overdue"))).count(),
        "awaiting_review": open.iter().filter(|s| status_is(s, "awaiting_review")).count(),
        "in_testing": open.iter().filter(|s| status_is(s, "in_testing")).count(),
        "ready": open.iter().filter(|s| status_is(s, "ready")).count(),
        "period_months": months,
    })
}

/// A work order for tests requested through a laboratory instruction (sample register).
pub fn create_order_from_tests(
    test_ids: &[String],
    priority: &str,
    technician: &str,
    agreed_due: &str,
    user: &str,
) -> AppResult<Record> {
    let tests = by_id(list("lab_tests")?);
    let mut picked: Vec<&Record> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for tid in test_ids {
        if !seen.insert(tid.as_str()) {
            continue;
        }
        match tests.get(tid) {
            Some(t) => picked.push(t),
            None => return Err(error("A laboratory test was not found; reload the list")),
        }
    }
    if picked.is_empty() {
        return Err(error("Choose the tests for the work order"));
    }
    let mut projects: Vec<String> = Vec::new();
    for t in &picked {
        let p = or_str(t.get("project_id"));
        if !p.is_empty() && !projects.contains(&p) {
            projects.push(p);
        }
    }
    if projects.len() > 1 {
        return Err(error(
            "The tests belong to different projects; make one work order per project",
        ));
    }
    let received = picked
        .iter()
        .filter(|t| truthy(t.get("received")))
        .map(|t| pystr(t.get("received")))
        .min()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| iso(today()));
    let pick = |v: &str, default: &str| {
        if v.is_empty() {
            default.to_string()
        } else {
            v.to_string()
        }
    };
    let data = json!({
        "project_id": projects.first().cloned().unwrap_or_default(), "received": received,
        "priority": pick(priority, "normal"), "technician": technician, "agreed_due": agreed_due,
        "tests": picked.iter().map(|t| json!({"lab_test_id": t.get("id")})).collect::<Vec<_>>(),
    });
    let data = match data {
        Value::Object(m) => m,
        _ => Record::new(),
    };
    docstore::with_lock(&records::lock_name("lab_work_orders"), || {
        let mut record = records::save("lab_work_orders", &data, user, None, None)?;
        record.insert("source".into(), json!("instruction"));
        records::write_record("lab_work_orders", &record)?;
        Ok(record)
    })
}

// --------------------------------------------------------------------------- counters and overview

/// Counters for the menu.
pub fn summary(role: &str, email: &str, today_: Option<NaiveDate>) -> AppResult<Value> {
    let today_ = today_.unwrap_or_else(today);
    let me = email.to_lowercase();
    let mine: Vec<Record> = list("tasks")?
        .into_iter()
        .filter(|t| {
            or_str(t.get("assignee")).to_lowercase() == me
                && t.get("status") != Some(&json!("done"))
        })
        .collect();
    let inbox = submission_inbox(role, email)?;
    let state_is = |i: &Value, s: &str| i.get("state") == Some(&json!(s));
    let mut out = json!({
        "tasks_open": mine.len(),
        "tasks_overdue": mine.iter().filter(|t| task_overdue(t, today_)).count(),
        "submissions_waiting": inbox.iter().filter(|i| state_is(i, "submitted") || state_is(i, "returned")).count(),
        "submissions_open": inbox.len(),
        "lab_overdue": null, "roster_warnings": null,
    });
    let lwo = entity("lab_work_orders")?;
    if matches!(role, "admin" | "manager" | "lab") && records::can_read(lwo, role) {
        let cfg = settings()?;
        let tests = by_id(list("lab_tests")?);
        let count = list("lab_work_orders")?
            .iter()
            .filter(|o| truthy(order_state(o, &tests, &cfg, today_).get("overdue")))
            .count();
        out["lab_overdue"] = json!(count);
    }
    if matches!(role, "admin" | "manager") {
        let cfg = settings()?;
        let count = list("crew_deployments")?
            .iter()
            .filter(|r| {
                matches!(
                    deployment_figures(r, today_, &cfg)
                        .get("compliance")
                        .and_then(Value::as_str),
                    Some("expired" | "missing")
                )
            })
            .count();
        out["roster_warnings"] = json!(count);
    }
    Ok(out)
}

/// Tasks, field submissions, crew and laboratory turnaround for the management dashboard.
pub fn overview(role: &str, email: &str, today_: Option<NaiveDate>) -> AppResult<Value> {
    let today_ = today_.unwrap_or_else(today);
    let mut out = Map::new();
    out.insert("as_of".into(), json!(iso(today_)));
    if records::can_read(entity("tasks")?, role) {
        let tasks = list("tasks")?;
        let projects = by_id(list("projects")?);
        let empty = Record::new();
        let mut per: IndexMap<String, (Value, Value, i64, i64)> = IndexMap::new();
        for t in &tasks {
            if is_done(t) {
                continue;
            }
            let pid = or_str(t.get("project_id"));
            let p = projects.get(&pid).unwrap_or(&empty);
            let s = per.entry(pid).or_insert_with(|| {
                (
                    or_value(p.get("code"), json!("")),
                    or_value(p.get("name"), json!("")),
                    0,
                    0,
                )
            });
            s.2 += 1;
            s.3 += i64::from(task_overdue(t, today_));
        }
        let mut per: Vec<(String, (Value, Value, i64, i64))> = per.into_iter().collect();
        per.sort_by_key(|(_, s)| (-s.3, -s.2));
        let mut summary = task_summary(&tasks, today_);
        summary.insert(
            "projects".into(),
            Value::Array(
                per.into_iter()
                    .take(8)
                    .map(|(pid, (code, name, open, overdue))| {
                        json!({"project_id": pid, "code": code, "name": name, "open": open,
                               "overdue": overdue})
                    })
                    .collect(),
            ),
        );
        out.insert("tasks".into(), Value::Object(summary));
    } else {
        out.insert("tasks".into(), Value::Null);
    }
    let subs_entity = entity("field_submissions")?;
    if records::can_read(subs_entity, role) {
        let subs: Vec<Record> = list("field_submissions")?
            .into_iter()
            .filter(|r| records::can_see(subs_entity, role, r, email))
            .collect();
        let mut by_state = Map::new();
        for (k, _) in SUB_STATES {
            by_state.insert(
                k.into(),
                json!(subs.iter().filter(|r| sub_state(r) == json!(k)).count()),
            );
        }
        let month = py::truncate(&iso(today_), 7);
        out.insert(
            "submissions".into(),
            json!({
                "by_state": by_state,
                "waiting": subs.iter().filter(|r| r.get("sub_status") == Some(&json!("submitted"))).count(),
                "this_month": subs.iter()
                    .filter(|r| py::truncate(&or_str(r.get("submitted_at")), 7) == month).count(),
            }),
        );
    } else {
        out.insert("submissions".into(), Value::Null);
    }
    if records::can_read(entity("crew_deployments")?, role) {
        let crew = roster(role, email, "", Some(today_))?;
        out.insert(
            "crew".into(),
            crew.get("totals").cloned().unwrap_or(Value::Null),
        );
    } else {
        out.insert("crew".into(), Value::Null);
    }
    if records::can_read(entity("lab_work_orders")?, role) {
        let board = lab_board(role, email, Some(today_))?;
        out.insert(
            "lab".into(),
            board.get("kpis").cloned().unwrap_or(Value::Null),
        );
        out.insert(
            "lab_basis".into(),
            board.get("basis").cloned().unwrap_or(Value::Null),
        );
    } else {
        out.insert("lab".into(), Value::Null);
    }
    Ok(Value::Object(out))
}

// --------------------------------------------------------------------------- hooks (entities_work.py)

/// Compute hook of projects (after the zone hook): a project entering the contract or ongoing stage
/// gets its standard phase tasks (never twice).
pub fn project_tasks(record: &mut Record) -> AppResult<()> {
    let status = record.get("status").and_then(Value::as_str).unwrap_or("");
    if !TRIGGER_STATUSES.contains(&status) {
        return Ok(());
    }
    let prev = previous("projects", record)?;
    if prev
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| TRIGGER_STATUSES.contains(&s))
    {
        return Ok(());
    }
    let user = or_str(record.get("updated_by"));
    create_standard_tasks(record, &user, prev.is_empty())?;
    Ok(())
}

#[cfg(test)]
#[path = "erp_work_tests.rs"]
mod tests;
