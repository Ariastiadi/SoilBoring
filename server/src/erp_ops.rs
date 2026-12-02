//! Calculations of the operations ERP modules (port of `erp_ops.py`, entities in
//! `entities_ops.py`).
//!
//! Each `compute_*` function is a compute hook: it runs on every save inside the entity lock, fills
//! the readonly fields and refuses input that cannot be stored (`AppError::Invalid`). Values that
//! depend on other records changing later (the effective equipment status, maintenance due dates,
//! procurement stage) are also worked out live by the functions further down, used by
//! `routers/erp_ops.rs`.
//!
//! Warnings are stored as `warnings` = `[{"text": English template, "vars": {...}, "money": [var
//! names]}]` so the interface can translate the template and format the values; `warning_count`
//! is their number.
//!
//! Numbers follow the Python code operation by operation (IEEE doubles, `round()` half to even,
//! `sum()` with Neumaier compensation). Where Python sends an `int` (counts, `sum()` of nothing,
//! the default settings) the JSON number is an integer, otherwise a float.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Map, Value};

use crate::calcbase::{item, parse_py_float, py_round, py_sum, table, Calc, Item};
use crate::error::{AppError, AppResult};
use crate::records::{self, Record};
use crate::{auth, entities, erp_lab, py};

// --------------------------------------------------------------------------- Python helpers

/// `record.get(key)`: a stored `null` reads as missing (`None`).
pub fn get<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    m.get(key).filter(|v| !v.is_null())
}

/// `bool(record.get(key))`.
pub fn truthy(m: &Map<String, Value>, key: &str) -> bool {
    py::truthy_opt(m.get(key))
}

/// `str(record.get(key) or "")`.
pub fn text(m: &Map<String, Value>, key: &str) -> String {
    py::str_or_empty(m.get(key))
}

/// `str(record.get(key) or "").strip()` is not empty.
pub fn filled(m: &Map<String, Value>, key: &str) -> bool {
    !py::strip(&text(m, key)).is_empty()
}

/// `record.get(key) == value` for a text value.
pub fn is(m: &Map<String, Value>, key: &str, value: &str) -> bool {
    m.get(key).and_then(Value::as_str) == Some(value)
}

/// `record.get(key) in values` for text values.
pub fn is_in(m: &Map<String, Value>, key: &str, values: &[&str]) -> bool {
    m.get(key)
        .and_then(Value::as_str)
        .is_some_and(|v| values.contains(&v))
}

/// The objects of `record.get(key) or []`.
pub fn rows<'a>(m: &'a Map<String, Value>, key: &str) -> Vec<&'a Map<String, Value>> {
    match m.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

/// Python `==` between JSON values: numbers by value (`True == 1`), dicts regardless of order.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    fn number(v: &Value) -> Option<f64> {
        match v {
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => i == j,
            _ => x.as_f64() == y.as_f64(),
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        (Value::Bool(_) | Value::Number(_), Value::Bool(_) | Value::Number(_)) => {
            number(a) == number(b)
        }
        _ => false,
    }
}

/// `a.get(k) == b.get(k)` (a missing key and `null` are both `None`).
pub fn eq_opt(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a.filter(|v| !v.is_null()), b.filter(|v| !v.is_null())) {
        (None, None) => true,
        (Some(x), Some(y)) => py_eq(x, y),
        _ => false,
    }
}

/// `a or b or ... or last`: the first truthy value.
pub fn or_value(values: &[Option<&Value>], last: Value) -> Value {
    values
        .iter()
        .flatten()
        .find(|v| py::truthy(v))
        .map(|v| (*v).clone())
        .unwrap_or(last)
}

/// `.get(key)` as a JSON value (`None` → `null`).
pub fn val(m: &Map<String, Value>, key: &str) -> Value {
    get(m, key).cloned().unwrap_or(Value::Null)
}

/// `float(x)` → JSON float.
pub fn fl(x: f64) -> Value {
    json!(x)
}

/// Optional float → JSON float or `null`.
pub fn fl_opt(x: Option<f64>) -> Value {
    x.map_or(Value::Null, fl)
}

/// `round(x, n)` of a float.
pub fn round(x: f64, n: i32) -> f64 {
    py_round(x, n)
}

/// `min(a, b)` of Python: `a` unless `b < a`.
pub fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// `max(a, b)` of Python: `a` unless `b > a`.
pub fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// `sum()` of floats that is the integer 0 when there is nothing to add.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sum {
    Zero,
    Float(f64),
}

impl Sum {
    pub fn of(xs: &[f64]) -> Sum {
        if xs.is_empty() {
            Sum::Zero
        } else {
            Sum::Float(py_sum(xs))
        }
    }

    pub fn f(self) -> f64 {
        match self {
            Sum::Zero => 0.0,
            Sum::Float(x) => x,
        }
    }

    /// `round(s, n)`: stays the integer 0.
    pub fn round(self, n: i32) -> Value {
        match self {
            Sum::Zero => json!(0),
            Sum::Float(x) => fl(round(x, n)),
        }
    }

    pub fn value(self) -> Value {
        match self {
            Sum::Zero => json!(0),
            Sum::Float(x) => fl(x),
        }
    }
}

// --------------------------------------------------------------------------- small helpers

fn error(message: impl Into<String>) -> AppError {
    AppError::Invalid(message.into())
}

fn conflict(message: impl Into<String>) -> AppError {
    AppError::Conflict(message.into())
}

pub fn list(entity: &str) -> AppResult<Vec<Record>> {
    records::list_records(entity)
}

/// `records.get_record(...)`, or `{}` when there is no such record.
pub fn record_or_empty(entity: &str, record_id: &str) -> AppResult<Record> {
    match records::get_record(entity, record_id) {
        Ok(r) => Ok(r),
        Err(AppError::NotFound) => Ok(Record::new()),
        Err(e) => Err(e),
    }
}

/// Python 3.13 `date.fromisoformat`: `YYYY-MM-DD`, `YYYYMMDD` and the ISO week forms; the text
/// must be 7, 8 or 10 bytes long and characters after the date are not looked at.
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let b = text.as_bytes();
    if !matches!(b.len(), 7 | 8 | 10) {
        return None;
    }
    let digits = |p: usize, n: usize| -> Option<i32> {
        let s = b.get(p..p + n)?;
        s.iter()
            .all(u8::is_ascii_digit)
            .then(|| s.iter().fold(0i32, |a, d| a * 10 + i32::from(d - b'0')))
    };
    let year = digits(0, 4)?;
    let mut p = 4;
    let sep = b.get(p) == Some(&b'-');
    if sep {
        p += 1;
    }
    if b.get(p) == Some(&b'W') {
        p += 1;
        let week = digits(p, 2)?;
        p += 2;
        let day = if p < b.len() {
            if sep {
                if b.get(p) != Some(&b'-') {
                    return None;
                }
                p += 1;
            }
            digits(p, 1)?
        } else {
            1
        };
        if !(1..=9999).contains(&year) || !(1..=7).contains(&day) || week < 1 {
            return None;
        }
        let weekday = chrono::Weekday::try_from((day - 1) as u8).ok()?;
        let date = NaiveDate::from_isoywd_opt(year, week as u32, weekday)?;
        return (1..=9999).contains(&date.year()).then_some(date);
    }
    let month = digits(p, 2)?;
    p += 2;
    if sep {
        if b.get(p) != Some(&b'-') {
            return None;
        }
        p += 1;
    }
    let day = digits(p, 2)?;
    if year < 1 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month as u32, day as u32)
}

/// `_d`: a date from the first 10 characters of a value, or `None`.
pub fn d(value: Option<&Value>) -> Option<NaiveDate> {
    let value = value?;
    if !py::truthy(value) {
        return None;
    }
    parse_date(&py::truncate(&py::str_of(value), 10))
}

/// `_d(record.get(key))`.
pub fn date_of(m: &Map<String, Value>, key: &str) -> Option<NaiveDate> {
    d(m.get(key))
}

/// `_n`: a number, 0.0 when empty or not a number.
pub fn n(value: Option<&Value>) -> f64 {
    opt(value).unwrap_or(0.0)
}

/// `_opt`: a number, or `None` when empty or not a number.
pub fn opt(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => parse_py_float(s),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(x) => x.as_f64(),
        _ => None,
    }
}

/// `_n(record.get(key))`.
pub fn num(m: &Map<String, Value>, key: &str) -> f64 {
    n(m.get(key))
}

/// `_opt(record.get(key))`.
pub fn num_opt(m: &Map<String, Value>, key: &str) -> Option<f64> {
    opt(m.get(key))
}

/// `int(_n(...))`: truncated toward zero.
pub fn int_of(m: &Map<String, Value>, key: &str) -> i64 {
    trunc(num(m, key))
}

/// `int(x)` of a float (saturating where Python would raise).
pub fn trunc(x: f64) -> i64 {
    x.trunc() as i64
}

/// `_money`: `float(round(value))`.
pub fn money(value: f64) -> f64 {
    let r = py_round(value, 0);
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// `date.isoformat()`.
pub fn iso(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

pub fn iso_opt(day: Option<NaiveDate>) -> Value {
    day.map_or(Value::Null, |x| json!(iso(x)))
}

/// `date.today()` (the server's local date).
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn year_out_of_range(year: i128) -> AppError {
    error(format!("year {year} is out of range"))
}

/// Same day so many months later; the 31st becomes the last day of a shorter month.
pub fn add_months(day: NaiveDate, months: i64) -> AppResult<NaiveDate> {
    let index = i128::from(day.year()) * 12 + i128::from(day.month0()) + i128::from(months);
    let year = index.div_euclid(12);
    let month = (index.rem_euclid(12) + 1) as u32;
    if !(1..=9999).contains(&year) {
        return Err(year_out_of_range(year));
    }
    let year = year as i32;
    let last = (28..=31)
        .rev()
        .find(|dd| NaiveDate::from_ymd_opt(year, month, *dd).is_some())
        .unwrap_or(28);
    NaiveDate::from_ymd_opt(year, month, day.day().min(last))
        .ok_or_else(|| year_out_of_range(year.into()))
}

/// `date.fromordinal(day.toordinal() + days)`.
pub fn add_days(day: NaiveDate, days: i64) -> AppResult<NaiveDate> {
    let ordinal = i128::from(day.num_days_from_ce()) + i128::from(days);
    if ordinal < 1 {
        return Err(error("ordinal must be >= 1"));
    }
    i32::try_from(ordinal)
        .ok()
        .and_then(NaiveDate::from_num_days_from_ce_opt)
        .filter(|x| x.year() <= 9999)
        .ok_or_else(|| year_out_of_range(10000))
}

/// `(a - b).days`.
pub fn days_between(a: NaiveDate, b: NaiveDate) -> i64 {
    (a - b).num_days()
}

/// `_warn(out, text, money, **vars)`.
pub fn warn(out: &mut Vec<Value>, text: &str, money: &[&str], vars: Vec<(&str, Value)>) {
    let vars: Map<String, Value> = vars.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    out.push(json!({"text": text, "vars": vars, "money": money}));
}

pub fn set_warnings(record: &mut Record, warnings: Vec<Value>) {
    let count = warnings.len() as f64;
    record.insert("warnings".into(), Value::Array(warnings));
    record.insert("warning_count".into(), fl(count));
}

fn unique(entity: &str, record: &Record, key: &str, label: &str) -> AppResult<()> {
    let wanted = py::strip(&text(record, key)).to_lowercase();
    if wanted.is_empty() {
        return Ok(());
    }
    for other in list(entity)? {
        if !eq_opt(other.get("id"), record.get("id"))
            && py::strip(&text(&other, key)).to_lowercase() == wanted
        {
            return Err(conflict(format!(
                "{label} '{}' is already used",
                py::str_of(&val(record, key))
            )));
        }
    }
    Ok(())
}

// --------------------------------------------------------------------------- settings

pub const DEFAULT_SETTINGS: [(&str, i64); 13] = [
    ("two_quotes_from", 10_000_000),
    ("three_quotes_from", 50_000_000),
    ("wo_approval_limit", 25_000_000),
    ("due_soon_days", 30),
    ("due_soon_hours", 50),
    // Vendor evaluation (ISO 9001:2015 8.4.1 asks for criteria; the weights and limits are the
    // company's own).
    ("weight_quality", 30),
    ("weight_delivery", 25),
    ("weight_price", 20),
    ("weight_hse", 15),
    ("weight_responsiveness", 10),
    ("vendor_approved_from", 75),
    ("vendor_conditional_from", 60),
    ("vendor_reevaluate_months", 12),
];

/// The operations settings: the defaults (integers) with the saved values (floats) over them.
#[derive(Debug, Clone)]
pub struct Settings(Vec<(&'static str, Value)>);

impl Settings {
    pub fn defaults() -> Settings {
        Settings(
            DEFAULT_SETTINGS
                .iter()
                .map(|(k, v)| (*k, json!(v)))
                .collect(),
        )
    }

    pub fn from_saved(saved: Option<&Record>) -> Settings {
        let mut out = Settings::defaults();
        if let Some(saved) = saved {
            for (key, value) in out.0.iter_mut() {
                if let Some(x) = num_opt(saved, key) {
                    *value = fl(x);
                }
            }
        }
        out
    }

    /// The value as JSON (an integer for a default).
    pub fn value(&self, key: &str) -> Value {
        self.0
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or(json!(0.0))
    }

    pub fn get(&self, key: &str) -> f64 {
        self.value(key).as_f64().unwrap_or(0.0)
    }
}

pub fn settings() -> AppResult<Settings> {
    Ok(Settings::from_saved(
        records::get_singleton("ops_settings")?.as_ref(),
    ))
}

/// "require": a lab test cannot be marked done without authorised results; "warn" (default): it
/// is flagged.
pub fn lab_authorisation_mode() -> AppResult<&'static str> {
    let saved = records::get_singleton("ops_settings")?.unwrap_or_default();
    Ok(if is(&saved, "lab_authorisation", "require") {
        "require"
    } else {
        "warn"
    })
}

/// Role of a user account ("" when unknown).
pub fn role_of(email: &str) -> AppResult<String> {
    let me = email.to_lowercase();
    Ok(auth::list_users()?
        .iter()
        .filter_map(Value::as_object)
        .find(|u| text(u, "email").to_lowercase() == me)
        .map(|u| text(u, "role"))
        .unwrap_or_default())
}

/// Different people for each control step unless company settings turn it off.
pub fn separation_on() -> AppResult<bool> {
    let company = records::get_singleton("settings")?.unwrap_or_default();
    Ok(!matches!(
        company.get("approval_separation"),
        Some(Value::Bool(false))
    ))
}

// --------------------------------------------------------------------------- vendors

pub fn compute_vendor(record: &mut Record) -> AppResult<()> {
    unique("vendors", record, "name", "Name")
}

// ISO 9001:2015 8.4.1: criteria for the evaluation, selection, monitoring of performance and
// re-evaluation of external providers, with records of the evaluations.
pub const VENDOR_CRITERIA: [(&str, &str); 5] = [
    ("quality", "Quality of goods or work"),
    ("delivery", "Delivery on time and complete"),
    ("price", "Price and terms"),
    ("hse", "HSE, legal and document compliance"),
    ("responsiveness", "Responsiveness and service"),
];

/// Weighted score in %: each criterion's score 1–5 as a share of 5, weighted by the settings.
/// `None` until every criterion with a weight has a score.
pub fn vendor_score(scores: &Map<String, Value>, cfg: &Settings) -> Option<f64> {
    let mut total_w = 0.0;
    let mut acc = 0.0;
    for (key, _) in VENDOR_CRITERIA {
        let w = cfg.get(&format!("weight_{key}"));
        if w <= 0.0 {
            continue;
        }
        let s = opt(scores.get(key))?;
        total_w += w;
        acc += w * s / 5.0 * 100.0;
    }
    (total_w != 0.0).then(|| round(acc / total_w, 2))
}

pub fn vendor_outcome(score: Option<f64>, critical: bool, cfg: &Settings) -> &'static str {
    if critical {
        return "blocked";
    }
    let Some(score) = score else {
        return "";
    };
    if score >= cfg.get("vendor_approved_from") {
        "approved"
    } else if score >= cfg.get("vendor_conditional_from") {
        "conditional"
    } else {
        "blocked"
    }
}

pub fn compute_vendor_evaluation(record: &mut Record) -> AppResult<()> {
    let cfg = settings()?;
    let (pf, pt) = (date_of(record, "period_from"), date_of(record, "period_to"));
    if let (Some(pf), Some(pt)) = (pf, pt) {
        if pt < pf {
            return Err(error("Period to is before period from"));
        }
    }
    let critical = truthy(record, "critical_issue");
    if critical && !filled(record, "critical_note") {
        return Err(error("Describe the serious breach that blocks the vendor"));
    }
    let scores: Map<String, Value> = VENDOR_CRITERIA
        .iter()
        .map(|(key, _)| (key.to_string(), val(record, &format!("score_{key}"))))
        .collect();
    let score = vendor_score(&scores, &cfg);
    record.insert("score_pct".into(), fl_opt(score));
    let outcome = vendor_outcome(score, critical, &cfg);
    record.insert("outcome".into(), json!(outcome));
    let when = date_of(record, "date");
    let months = trunc(cfg.get("vendor_reevaluate_months"));
    let next = match when {
        Some(w) if months != 0 => json!(iso(add_months(w, months)?)),
        _ => Value::Null,
    };
    record.insert("next_evaluation".into(), next);
    let weights: Map<String, Value> = VENDOR_CRITERIA
        .iter()
        .map(|(key, _)| (key.to_string(), cfg.value(&format!("weight_{key}"))))
        .collect();
    record.insert("weights".into(), Value::Object(weights));
    let mut warnings = Vec::new();
    if score.is_none() && !critical {
        warn(&mut warnings, "Score every criterion", &[], vec![]);
    }
    if matches!(outcome, "conditional" | "blocked") && !filled(record, "actions") {
        warn(
            &mut warnings,
            "Write the improvement actions agreed with the vendor",
            &[],
            vec![],
        );
    }
    set_warnings(record, warnings);
    Ok(())
}

/// The vendor's status from its latest evaluation (by date): approved, conditional, blocked, or
/// not evaluated; and whether its re-evaluation is overdue.
pub fn vendor_standing(vendor_id: &str, evaluations: &[Record], today: NaiveDate) -> Record {
    let mut last: Option<(&Record, (String, String))> = None;
    for e in evaluations {
        if !(is(e, "vendor_id", vendor_id) && truthy(e, "outcome")) {
            continue;
        }
        let key = (text(e, "date"), text(e, "created_at"));
        if last.as_ref().is_none_or(|(_, best)| key > *best) {
            last = Some((e, key));
        }
    }
    let Some((last, _)) = last else {
        return json_map(
            json!({"status": "not_evaluated", "score": null, "date": null,
            "next_due": null, "reevaluation_overdue": false, "evaluation_id": null}),
        );
    };
    let due = date_of(last, "next_evaluation");
    json_map(json!({
        "status": py::str_of(&val(last, "outcome")),
        "score": fl_opt(num_opt(last, "score_pct")),
        "date": val(last, "date"),
        "next_due": val(last, "next_evaluation"),
        "reevaluation_overdue": due.is_some_and(|x| x < today),
        "evaluation_id": val(last, "id"),
    }))
}

fn json_map(value: Value) -> Record {
    match value {
        Value::Object(m) => m,
        _ => Record::new(),
    }
}

fn extend(row: &mut Record, more: Record) {
    for (k, v) in more {
        row.insert(k, v);
    }
}

/// Every vendor with its evaluation standing, from given records.
pub fn vendor_board_of(
    vendors: &[Record],
    evaluations: &[Record],
    today: NaiveDate,
) -> Vec<Record> {
    let mut sorted: Vec<&Record> = vendors.iter().collect();
    sorted.sort_by_key(|v| text(v, "name").to_lowercase());
    sorted
        .into_iter()
        .map(|v| {
            let mut row = json_map(json!({
                "id": val(v, "id"), "name": val(v, "name"), "category": val(v, "category"),
                "active": !matches!(v.get("active"), Some(Value::Bool(false))),
            }));
            extend(
                &mut row,
                vendor_standing(&text(v, "id"), evaluations, today),
            );
            row
        })
        .collect()
}

/// Every vendor with its evaluation standing (live), for the approved vendor list.
pub fn vendor_board(today: Option<NaiveDate>) -> AppResult<Vec<Record>> {
    let today = today.unwrap_or_else(self::today);
    Ok(vendor_board_of(
        &list("vendors")?,
        &list("vendor_evaluations")?,
        today,
    ))
}

// --------------------------------------------------------------------------- equipment

pub const ACTIVE_MOB: [&str; 3] = ["in_transit", "on_site", "demobilising"];
pub const BOOKED_MOB: [&str; 4] = ["planned", "in_transit", "on_site", "demobilising"];
pub const OPEN_WO: [&str; 4] = ["open", "scheduled", "in_progress", "waiting_parts"];

/// Latest completed work order of these types: its completion date and hour meter.
fn last_done(
    orders: &[Record],
    equipment_id: &str,
    types: &[&str],
) -> (Option<NaiveDate>, Option<f64>) {
    let mut best: Option<NaiveDate> = None;
    let mut hours: Option<f64> = None;
    for wo in orders {
        if !is(wo, "equipment_id", equipment_id)
            || !is(wo, "status", "completed")
            || !is_in(wo, "type", types)
        {
            continue;
        }
        if let Some(done) = date_of(wo, "completed_date") {
            if best.is_none_or(|b| done > b) {
                best = Some(done);
            }
        }
        if let Some(h) = num_opt(wo, "hour_meter") {
            if hours.is_none_or(|x| h > x) {
                hours = Some(h);
            }
        }
    }
    (best, hours)
}

fn latest(dates: &[Option<NaiveDate>]) -> Option<NaiveDate> {
    dates.iter().flatten().copied().max()
}

fn highest(values: &[Option<f64>]) -> Option<f64> {
    values.iter().flatten().copied().reduce(py_max)
}

fn date_status(due: Option<NaiveDate>, today: NaiveDate, soon_days: f64) -> &'static str {
    match due {
        None => "ok",
        Some(due) if due < today => "overdue",
        Some(due) if (days_between(due, today) as f64) <= soon_days => "due_soon",
        _ => "ok",
    }
}

pub fn rank(status: &str) -> i64 {
    match status {
        "due_soon" => 1,
        "missing" => 2,
        "overdue" => 3,
        _ => 0,
    }
}

/// Next calibration and service of one equipment item, from its own fields and the completed
/// work orders (the later of the two wins).
pub fn equipment_due(
    eq: &Record,
    orders: &[Record],
    today: NaiveDate,
    cfg: &Settings,
) -> AppResult<Record> {
    let eid = text(eq, "id");
    let cal_months = int_of(eq, "calibration_months");
    let (cal_done, _) = last_done(orders, &eid, &["calibration"]);
    let last_cal = latest(&[date_of(eq, "last_calibration"), cal_done]);
    let next_cal = match last_cal {
        Some(l) if cal_months != 0 => Some(add_months(l, cal_months)?),
        _ => None,
    };
    let cal_status = if cal_months == 0 {
        ""
    } else if last_cal.is_none() {
        "missing"
    } else {
        date_status(next_cal, today, cfg.get("due_soon_days"))
    };

    let svc_days = int_of(eq, "service_days");
    let svc_hours = num(eq, "service_hours");
    let (svc_done, svc_done_hours) = last_done(orders, &eid, &["preventive"]);
    let (_, any_hours) = last_done(
        orders,
        &eid,
        &["preventive", "corrective", "calibration", "inspection"],
    );
    let last_svc = latest(&[date_of(eq, "last_service_date"), svc_done]);
    let base = last_svc.or_else(|| date_of(eq, "in_service_date"));
    let last_svc_hours = highest(&[num_opt(eq, "last_service_hours"), svc_done_hours]);
    let hours_now = highest(&[num_opt(eq, "hour_meter"), any_hours]);
    let next_svc = match base {
        Some(b) if svc_days != 0 => Some(add_days(b, svc_days)?),
        _ => None,
    };
    let next_hours = (svc_hours != 0.0).then(|| last_svc_hours.unwrap_or(0.0) + svc_hours);
    let svc_status = if svc_days == 0 && svc_hours == 0.0 {
        ""
    } else if svc_days != 0 && base.is_none() && svc_hours == 0.0 {
        "missing"
    } else {
        let mut status = date_status(next_svc, today, cfg.get("due_soon_days"));
        if let (Some(next_hours), Some(hours_now)) = (next_hours, hours_now) {
            if hours_now >= next_hours {
                status = "overdue";
            } else if next_hours - hours_now <= cfg.get("due_soon_hours")
                && rank(status) < rank("due_soon")
            {
                status = "due_soon";
            }
        }
        status
    };
    Ok(json_map(json!({
        "last_calibration": iso_opt(last_cal),
        "next_calibration_due": iso_opt(next_cal),
        "calibration_days_left": next_cal.map(|x| days_between(x, today)),
        "calibration_status": cal_status,
        "last_service": iso_opt(last_svc),
        "next_service_due": iso_opt(next_svc),
        "service_days_left": next_svc.map(|x| days_between(x, today)),
        "next_service_hours": fl_opt(next_hours),
        "hours_now": fl_opt(hours_now),
        "service_status": svc_status,
    })))
}

pub fn compute_equipment(record: &mut Record) -> AppResult<()> {
    unique("equipment", record, "code", "Equipment code")?;
    let due = equipment_due(record, &list("work_orders")?, today(), &settings()?)?;
    for key in [
        "next_calibration_due",
        "next_service_due",
        "next_service_hours",
    ] {
        record.insert(key.into(), val(&due, key));
    }
    Ok(())
}

fn mob_period(mob: &Record) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let start = date_of(mob, "actual_mob_date").or_else(|| date_of(mob, "planned_mob_date"));
    let end = date_of(mob, "actual_demob_date").or_else(|| date_of(mob, "planned_demob_date"));
    (start, end)
}

fn lists_equipment(m: &Record, eid: &str) -> bool {
    rows(m, "equipment")
        .iter()
        .any(|r| is(r, "equipment_id", eid))
}

/// Effective status. The manual status decides for disposed, broken and in maintenance (and a
/// work order in progress means in maintenance); otherwise an active mobilisation (in transit, on
/// site, demobilising) that lists the equipment shows it as mobilised at that project's site.
/// The manual status is never overwritten; a mismatch is reported as a note.
pub fn equipment_state(eq: &Record, mobs: &[Record], orders: &[Record]) -> Record {
    let eid = text(eq, "id");
    let manual = {
        let m = text(eq, "status");
        if m.is_empty() {
            "available".to_string()
        } else {
            m
        }
    };
    let mut active: Vec<&Record> = mobs
        .iter()
        .filter(|m| is_in(m, "status", &ACTIVE_MOB) && lists_equipment(m, &eid))
        .collect();
    let key = |m: &Record| {
        py::str_or_empty(Some(&or_value(
            &[m.get("actual_mob_date"), m.get("planned_mob_date")],
            json!(""),
        )))
    };
    active.sort_by_key(|m| std::cmp::Reverse(key(m)));
    let mine = |w: &&Record| is(w, "equipment_id", &eid);
    let working = orders
        .iter()
        .filter(mine)
        .any(|w| is(w, "status", "in_progress"));
    let open_orders = orders
        .iter()
        .filter(mine)
        .filter(|w| is_in(w, "status", &OPEN_WO))
        .count();
    let mob = active.first().copied();
    let mut note = "";
    let status = if matches!(manual.as_str(), "disposed" | "broken" | "maintenance") {
        if mob.is_some() {
            note = "Listed on an active mobilisation";
        }
        manual.clone()
    } else if working {
        "maintenance".into()
    } else if mob.is_some() {
        "mobilised".into()
    } else {
        if manual == "mobilised" {
            note = "No active mobilisation lists this equipment";
        }
        manual.clone()
    };
    json_map(json!({
        "status": status, "manual_status": manual, "note": note,
        "location": or_value(&[mob.and_then(|m| m.get("to_location")), eq.get("location")], json!("")),
        "project_id": or_value(&[mob.and_then(|m| m.get("project_id")), eq.get("project_id")], json!("")),
        "mobilisation": mob.map_or(Value::Null, |m| json!({"id": val(m, "id"), "number": val(m, "number")})),
        "open_work_orders": open_orders,
    }))
}

fn by_code(items: &[Record]) -> Vec<&Record> {
    let mut sorted: Vec<&Record> = items.iter().collect();
    sorted.sort_by_key(|e| text(e, "code"));
    sorted
}

/// Every equipment item with its effective status and due dates, from given records.
pub fn equipment_board_of(
    equipment: &[Record],
    mobs: &[Record],
    orders: &[Record],
    today: NaiveDate,
    cfg: &Settings,
) -> AppResult<Vec<Record>> {
    let mut out = Vec::new();
    for eq in by_code(equipment) {
        let mut row = json_map(json!({
            "id": val(eq, "id"), "code": val(eq, "code"), "name": val(eq, "name"),
            "category": val(eq, "category"),
        }));
        extend(&mut row, equipment_state(eq, mobs, orders));
        extend(&mut row, equipment_due(eq, orders, today, cfg)?);
        out.push(row);
    }
    Ok(out)
}

/// Every equipment item with its effective status and due dates (live).
pub fn equipment_board(today: Option<NaiveDate>) -> AppResult<Vec<Record>> {
    let today = today.unwrap_or_else(self::today);
    let cfg = settings()?;
    equipment_board_of(
        &list("equipment")?,
        &list("mobilisations")?,
        &list("work_orders")?,
        today,
        &cfg,
    )
}

fn s(m: &Record, key: &str) -> String {
    m.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Preventive schedule from an equipment board: calibrations and services overdue or due soon,
/// as a result for ResultView, plus the raw rows under "items".
pub fn maintenance_due_of(board: &[Record]) -> Value {
    let mut items: Vec<Record> = Vec::new();
    for b in board.iter().filter(|b| !is(b, "status", "disposed")) {
        if is_in(b, "calibration_status", &["overdue", "due_soon", "missing"]) {
            items.push(json_map(json!({
                "equipment_id": val(b, "id"), "code": val(b, "code"), "name": val(b, "name"), "kind": "calibration",
                "status": val(b, "calibration_status"), "due": val(b, "next_calibration_due"),
                "days_left": val(b, "calibration_days_left"), "due_hours": null, "hours_now": null,
            })));
        }
        if is_in(b, "service_status", &["overdue", "due_soon", "missing"]) {
            items.push(json_map(json!({
                "equipment_id": val(b, "id"), "code": val(b, "code"), "name": val(b, "name"), "kind": "service",
                "status": val(b, "service_status"), "due": val(b, "next_service_due"),
                "days_left": val(b, "service_days_left"), "due_hours": val(b, "next_service_hours"),
                "hours_now": val(b, "hours_now"),
            })));
        }
    }
    let due_key = |i: &Record| {
        let due = s(i, "due");
        if due.is_empty() {
            "0000".to_string()
        } else {
            due
        }
    };
    items.sort_by(|a, b| {
        (-rank(&s(a, "status")), due_key(a)).cmp(&(-rank(&s(b, "status")), due_key(b)))
    });
    let rows: Vec<Vec<Value>> = items
        .iter()
        .map(|i| {
            let kind = if s(i, "kind") == "calibration" {
                "Calibration"
            } else {
                "Servicing"
            };
            let status = match s(i, "status").as_str() {
                "overdue" => "Overdue",
                "due_soon" => "Due soon",
                _ => "No record yet",
            };
            vec![
                val(i, "code"),
                val(i, "name"),
                json!(kind),
                json!(status),
                or_value(&[i.get("due")], json!("–")),
                val(i, "days_left"),
                val(i, "due_hours"),
                val(i, "hours_now"),
            ]
        })
        .collect();
    let overdue = items
        .iter()
        .filter(|i| is_in(i, "status", &["overdue", "missing"]))
        .count();
    let soon = items.iter().filter(|i| is(i, "status", "due_soon")).count();
    let tables = if rows.is_empty() {
        vec![]
    } else {
        vec![table(
            "Maintenance and calibration due",
            &[
                "Code",
                "Equipment",
                "Work",
                "Status",
                "Due date",
                "Days left",
                "Due at (h)",
                "Hour meter (h)",
            ],
            rows,
            Some(&["Code", "Work", "Status", "Due date"]),
            None,
        )]
    };
    let mut out = Calc {
        summary: vec![item("Overdue", json!(overdue), ""), item("Due soon", json!(soon), "")],
        tables,
        notes: vec![
            "Due dates come from the interval and the later of the last date on the equipment card and the last completed work order of that type.".into(),
            "A service is also due when the hour meter reaches the last service reading plus the hour interval.".into(),
            "Calibration with no date recorded yet counts as overdue.".into(),
        ],
        ..Calc::default()
    }
    .to_value();
    if let Value::Object(m) = &mut out {
        m.insert(
            "items".into(),
            Value::Array(items.into_iter().map(Value::Object).collect()),
        );
    }
    out
}

/// Preventive schedule (live).
pub fn maintenance_due(today: Option<NaiveDate>) -> AppResult<Value> {
    Ok(maintenance_due_of(&equipment_board(today)?))
}

// --------------------------------------------------------------------------- maintenance performance

pub const SCHEDULED_TYPES: [&str; 3] = ["preventive", "calibration", "inspection"];

pub const MAINTENANCE_NOTES: [&str; 6] = [
    "Availability (time based, EN 13306): the share of the required time the equipment was able to perform = up time ÷ (up time + down time). Required time = calendar days in the period since the equipment came into service; down time = the downtime of the work orders completed in the period.",
    "MTBF, mean operating time between failures (IEC 60050-192:2015, 192-05-13; EN 13306): up time in the period ÷ number of failures (repair work orders reported in the period). Operating hours are not logged, so up time is counted in calendar days.",
    "MTTR, mean time to restoration (IEC 60050-192:2015, 192-07-23; EN 13306): the average time from the failure (taken as the day the repair was reported, 192-07-06 note 1) until the equipment was restored, over the repairs completed in the period, unless the downtime was entered by hand.",
    "Preventive share: preventive, calibration and inspection work orders (maintenance carried out to a schedule, IEC 60050-192 192-06-05 and 192-06-12) as a share of all work orders completed in the period. SMRP measures planned work in labour hours (metric 5.3.1); labour hours are not recorded here, so work orders are counted.",
    "PM compliance (after SMRP metric 5.4.14 as quoted on the SMRP member forum): a scheduled work order is on time when completed by its planned date plus 20% of the service or calibration interval, at most 28 days; work orders past that window and still open count as late; those still inside it are not counted yet.",
    "Same-day work counts as 0 days of downtime unless the downtime is entered.",
];

/// Tolerance after the planned date: 20% of the interval, at most 28 days (0 when no interval).
fn pm_window_days(eq: &Record, wo_type: &str) -> f64 {
    let freq = if wo_type == "calibration" {
        num(eq, "calibration_months") * 365.0 / 12.0
    } else {
        num(eq, "service_days")
    };
    if freq > 0.0 {
        py_min(0.2 * freq, 28.0)
    } else {
        0.0
    }
}

fn pct1(a: i64, b: i64) -> Value {
    if b != 0 {
        fl(round(a as f64 / b as f64 * 100.0, 1))
    } else {
        Value::Null
    }
}

/// Maintenance performance of one equipment item over [start, end] (both days counted), with the
/// times to restoration of its repairs; `None` when it was not in service in the period.
pub fn equipment_metrics(
    eq: &Record,
    orders: &[Record],
    start: NaiveDate,
    end: NaiveDate,
    today: NaiveDate,
) -> AppResult<Option<(Record, Vec<f64>)>> {
    let begin = match date_of(eq, "in_service_date") {
        Some(since) => start.max(since),
        None => start,
    };
    if begin > end {
        return Ok(None);
    }
    let required = (days_between(end, begin) + 1) as f64;
    let mine: Vec<&Record> = orders
        .iter()
        .filter(|w| eq_opt(w.get("equipment_id"), eq.get("id")) && !is(w, "status", "cancelled"))
        .collect();
    let inside = |x: Option<NaiveDate>| x.is_some_and(|x| begin <= x && x <= end);
    let done: Vec<&Record> = mine
        .iter()
        .copied()
        .filter(|w| is(w, "status", "completed") && inside(date_of(w, "completed_date")))
        .collect();
    let down_sum = Sum::of(&done.iter().map(|w| num(w, "downtime")).collect::<Vec<_>>());
    // min(required, sum): the integer 0 when nothing was completed.
    let downtime = match down_sum {
        Sum::Zero => Sum::Zero,
        Sum::Float(x) => Sum::Float(py_min(required, x)),
    };
    let up = required - downtime.f();
    let failures = mine
        .iter()
        .filter(|w| is(w, "type", "corrective") && inside(date_of(w, "date")))
        .count() as i64;
    let ttr: Vec<f64> = done
        .iter()
        .filter(|w| is(w, "type", "corrective") && num_opt(w, "downtime").is_some())
        .map(|w| num(w, "downtime"))
        .collect();
    let scheduled_done = done
        .iter()
        .filter(|w| is_in(w, "type", &SCHEDULED_TYPES))
        .count() as i64;
    let corrective_done = done.iter().filter(|w| is(w, "type", "corrective")).count() as i64;
    let (mut on_time, mut late, mut pending) = (0i64, 0i64, 0i64);
    for w in &mine {
        if !is_in(w, "type", &SCHEDULED_TYPES) {
            continue;
        }
        let required_on = date_of(w, "planned_date").or_else(|| date_of(w, "date"));
        let Some(required_on) = required_on.filter(|x| inside(Some(*x))) else {
            continue;
        };
        let deadline = add_days(required_on, trunc(pm_window_days(eq, &s(w, "type"))))?;
        let completed = if is(w, "status", "completed") {
            date_of(w, "completed_date")
        } else {
            None
        };
        match completed {
            Some(c) if c <= deadline => on_time += 1,
            Some(_) => late += 1,
            None if today > deadline => late += 1,
            None => pending += 1,
        }
    }
    let row = json_map(json!({
        "id": val(eq, "id"), "code": val(eq, "code"), "name": val(eq, "name"),
        "required_days": required, "downtime_days": downtime.round(2), "up_days": round(up, 2),
        "availability_pct": if required != 0.0 { fl(round(up / required * 100.0, 1)) } else { Value::Null },
        "failures": failures,
        "mtbf_days": if failures != 0 { fl(round(up / failures as f64, 1)) } else { Value::Null },
        "repairs_completed": ttr.len(),
        "mttr_days": if ttr.is_empty() { Value::Null } else { fl(round(py_sum(&ttr) / ttr.len() as f64, 2)) },
        "scheduled_done": scheduled_done, "corrective_done": corrective_done,
        "preventive_pct": pct1(scheduled_done, scheduled_done + corrective_done),
        "pm_on_time": on_time, "pm_late": late, "pm_pending": pending,
        "pm_compliance_pct": pct1(on_time, on_time + late),
    }));
    Ok(Some((row, ttr)))
}

/// Availability, MTBF, MTTR, preventive share and PM compliance from given records.
pub fn maintenance_metrics_of(
    equipment: &[Record],
    orders: &[Record],
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    today: NaiveDate,
) -> AppResult<Value> {
    let end = end.unwrap_or(today);
    let start = match start {
        Some(x) => x,
        None => add_days(add_months(end, -12)?, 1)?,
    };
    if start > end {
        return Err(error("The period starts after it ends"));
    }
    let mut rows: Vec<Record> = Vec::new();
    let mut ttr: Vec<f64> = Vec::new();
    for eq in by_code(equipment) {
        if is(eq, "status", "disposed") {
            continue;
        }
        if let Some((m, t)) = equipment_metrics(eq, orders, start, end, today)? {
            rows.push(m);
            ttr.extend(t);
        }
    }
    let floats = |key: &str| rows.iter().map(|r| num(r, key)).collect::<Vec<_>>();
    let ints = |key: &str| {
        rows.iter()
            .map(|r| val(r, key).as_i64().unwrap_or(0))
            .sum::<i64>()
    };
    let req = Sum::of(&floats("required_days"));
    let up = Sum::of(&floats("up_days"));
    let fails = ints("failures");
    let sched = ints("scheduled_done");
    let corr = ints("corrective_done");
    let on_time = ints("pm_on_time");
    let late = ints("pm_late");
    let req_f = req.f();
    let up_f = up.f();
    let down = match (req, up) {
        (Sum::Zero, Sum::Zero) => Sum::Zero,
        _ => Sum::Float(req_f - up_f),
    };
    let fleet = json!({
        "equipment": rows.len(), "required_days": req.value(), "up_days": up.round(2),
        "downtime_days": down.round(2),
        "availability_pct": if req_f != 0.0 { fl(round(up_f / req_f * 100.0, 1)) } else { Value::Null },
        "failures": fails,
        "mtbf_days": if fails != 0 { fl(round(up_f / fails as f64, 1)) } else { Value::Null },
        "repairs_completed": ttr.len(),
        "mttr_days": if ttr.is_empty() { Value::Null } else { fl(round(py_sum(&ttr) / ttr.len() as f64, 2)) },
        "scheduled_done": sched, "corrective_done": corr,
        "preventive_pct": pct1(sched, sched + corr),
        "pm_on_time": on_time, "pm_late": late, "pm_compliance_pct": pct1(on_time, on_time + late),
    });
    let table_rows: Vec<Vec<Value>> = rows
        .iter()
        .map(|r| {
            [
                "code",
                "name",
                "availability_pct",
                "failures",
                "mtbf_days",
                "mttr_days",
                "preventive_pct",
                "pm_compliance_pct",
                "downtime_days",
            ]
            .iter()
            .map(|k| val(r, k))
            .collect()
        })
        .collect();
    let headline = |label: &str, key: &str, unit: &str| item(label, fleet[key].clone(), unit);
    let tables = if table_rows.is_empty() {
        vec![]
    } else {
        vec![table(
            "Maintenance performance per equipment",
            &[
                "Code",
                "Equipment",
                "Availability (%)",
                "Failures",
                "MTBF (days)",
                "MTTR (days)",
                "Preventive share (%)",
                "PM compliance (%)",
                "Down time (days)",
            ],
            table_rows,
            Some(&["Code", "Availability (%)", "MTBF (days)", "MTTR (days)"]),
            None,
        )]
    };
    let mut out = Calc {
        summary: vec![
            headline("Availability", "availability_pct", "%"),
            headline("MTBF", "mtbf_days", "days"),
            headline("MTTR", "mttr_days", "days"),
        ],
        values: vec![
            headline("Availability", "availability_pct", "%"),
            headline("MTBF", "mtbf_days", "days"),
            headline("MTTR", "mttr_days", "days"),
            item("Failures (repairs reported)", fl(fails as f64), ""),
            headline(
                "Preventive share of completed work orders",
                "preventive_pct",
                "%",
            ),
            headline("PM compliance", "pm_compliance_pct", "%"),
            headline("Down time", "downtime_days", "days"),
        ],
        tables,
        notes: MAINTENANCE_NOTES.iter().map(|x| x.to_string()).collect(),
        method: "EN 13306; IEC 60050-192:2015; SMRP Best Practices metrics".into(),
        ..Calc::default()
    }
    .to_value();
    if let Value::Object(m) = &mut out {
        m.insert("period".into(), json!({"from": iso(start), "to": iso(end)}));
        m.insert("fleet".into(), fleet);
        m.insert(
            "equipment".into(),
            Value::Array(rows.into_iter().map(Value::Object).collect()),
        );
    }
    Ok(out)
}

/// Availability, MTBF, MTTR, preventive share and PM compliance per equipment item and for the
/// whole fleet (equipment not disposed) over a period, default the last 12 months to today.
pub fn maintenance_metrics(
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    today: Option<NaiveDate>,
) -> AppResult<Value> {
    let today = today.unwrap_or_else(self::today);
    maintenance_metrics_of(
        &list("equipment")?,
        &list("work_orders")?,
        start,
        end,
        today,
    )
}

// --------------------------------------------------------------------------- mobilisation

pub fn compute_mobilisation(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let (pm, pd) = (
        date_of(record, "planned_mob_date"),
        date_of(record, "planned_demob_date"),
    );
    let (am, ad) = (
        date_of(record, "actual_mob_date"),
        date_of(record, "actual_demob_date"),
    );
    if let (Some(pm), Some(pd)) = (pm, pd) {
        if pd < pm {
            return Err(error(
                "Planned demobilisation is before the planned mobilisation",
            ));
        }
    }
    if let (Some(am), Some(ad)) = (am, ad) {
        if ad < am {
            return Err(error("Back at base is before arrived on site"));
        }
    }
    let status = record
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let status_is = |list: &[&str]| list.contains(&status.as_str()) && !status.is_empty();
    if status_is(&["on_site", "demobilising", "returned"]) && am.is_none() {
        warn(
            &mut warnings,
            "Enter the date of arrival on site",
            &[],
            vec![],
        );
    }
    if status_is(&["returned"]) && ad.is_none() {
        warn(&mut warnings, "Enter the date back at base", &[], vec![]);
    }
    let total =
        money(num(record, "mob_cost") + num(record, "demob_cost") + num(record, "other_cost"));
    record.insert("total_cost".into(), fl(total));
    let equipment_rows: Vec<Record> = rows(record, "equipment").into_iter().cloned().collect();
    let count = match record.get("equipment") {
        Some(Value::Array(items)) => items.len(),
        _ => 0,
    };
    record.insert("equipment_count".into(), fl(count as f64));
    let planned = match (pm, pd) {
        (Some(pm), Some(pd)) => fl((days_between(pd, pm) + 1) as f64),
        _ => Value::Null,
    };
    record.insert("planned_days".into(), planned);
    let end = ad.or_else(|| (am.is_some() && status_is(&ACTIVE_MOB)).then(today));
    let actual = match (am, end) {
        (Some(am), Some(end)) if end >= am => fl((days_between(end, am) + 1) as f64),
        _ => Value::Null,
    };
    record.insert("actual_days".into(), actual);

    let equipment: HashMap<String, Record> = list("equipment")?
        .into_iter()
        .map(|e| (text(&e, "id"), e))
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let (start, finish) = mob_period(record);
    let booked = status_is(&BOOKED_MOB);
    let others: Vec<Record> = list("mobilisations")?
        .into_iter()
        .filter(|m| !eq_opt(m.get("id"), record.get("id")) && is_in(m, "status", &BOOKED_MOB))
        .collect();
    for row in &equipment_rows {
        let Some(eid) = row.get("equipment_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(eq) = equipment.get(eid) else {
            continue;
        };
        let label = format!(
            "{} {}",
            py::str_of(&val(eq, "code")),
            py::str_of(&val(eq, "name"))
        );
        if seen.contains(eid) {
            warn(
                &mut warnings,
                "{equipment} is listed twice",
                &[],
                vec![("equipment", json!(label))],
            );
            continue;
        }
        seen.insert(eid.to_string());
        if booked && is(eq, "status", "disposed") {
            return Err(error("Disposed equipment cannot be mobilised"));
        }
        if booked && is_in(eq, "status", &["broken", "maintenance"]) {
            warn(
                &mut warnings,
                "{equipment} is marked broken or in maintenance",
                &[],
                vec![("equipment", json!(label))],
            );
        }
        if !booked {
            continue;
        }
        for other in &others {
            if !lists_equipment(other, eid) {
                continue;
            }
            let (o_start, o_end) = mob_period(other);
            // Open-ended periods overlap everything after their start.
            let a = match (start, o_end) {
                (Some(x), Some(y)) => x <= y,
                _ => true,
            };
            let b = match (o_start, finish) {
                (Some(x), Some(y)) => x <= y,
                _ => true,
            };
            if a && b {
                warn(
                    &mut warnings,
                    "{equipment} is also on mobilisation {number} in the same period",
                    &[],
                    vec![
                        ("equipment", json!(label)),
                        ("number", or_value(&[other.get("number")], json!(""))),
                    ],
                );
            }
        }
    }
    set_warnings(record, warnings);
    Ok(())
}

// --------------------------------------------------------------------------- work orders

pub fn compute_work_order(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let (start, done) = (
        date_of(record, "start_date"),
        date_of(record, "completed_date"),
    );
    if is(record, "status", "completed") && done.is_none() {
        return Err(error("Enter the completion date of a completed work order"));
    }
    if let (Some(start), Some(done)) = (start, done) {
        if done < start {
            return Err(error("Completed on is before work started"));
        }
    }
    let parts = py_sum(
        &rows(record, "parts")
            .iter()
            .map(|p| num(p, "qty") * num(p, "unit_cost"))
            .collect::<Vec<_>>(),
    );
    record.insert("parts_cost".into(), fl(money(parts)));
    let total = money(parts + num(record, "labour_cost") + num(record, "vendor_cost"));
    record.insert("total_cost".into(), fl(total));
    let manual = num_opt(record, "downtime_days");
    let reported = date_of(record, "date");
    let downtime = match (manual, reported, done) {
        (Some(m), _, _) => fl(m),
        // A repair: down from the failure (taken as the day it was reported) until restored (time
        // to restoration, IEC 60050-192:2015 192-07-06 and its note 1).
        (None, Some(r), Some(dn)) if is(record, "type", "corrective") && dn >= r => {
            fl(days_between(dn, r) as f64)
        }
        _ => match (start, done) {
            (Some(st), Some(dn)) => fl(days_between(dn, st) as f64),
            _ => Value::Null,
        },
    };
    record.insert("downtime".into(), downtime);
    record.insert("next_calibration_due".into(), Value::Null);
    let cfg = settings()?;
    if total > cfg.get("wo_approval_limit")
        && !truthy(record, "procurement_id")
        && !is(record, "status", "cancelled")
    {
        warn(
            &mut warnings,
            "The cost is above {limit}: raise a purchase request (procurement card) for approval",
            &["limit"],
            vec![("limit", cfg.value("wo_approval_limit"))],
        );
    }
    if is(record, "performed_by", "vendor") && !truthy(record, "vendor_id") {
        warn(
            &mut warnings,
            "Choose the vendor that does the work",
            &[],
            vec![],
        );
    }
    if is(record, "type", "calibration") && is(record, "status", "completed") {
        if !truthy(record, "certificate_no") {
            warn(
                &mut warnings,
                "Enter the calibration certificate number",
                &[],
                vec![],
            );
        }
        let eq = record_or_empty("equipment", &text(record, "equipment_id"))?;
        let failed = is(record, "calibration_result", "fail");
        if failed {
            warn(&mut warnings,
                "Calibration failed: the equipment must not be used until it is repaired and calibrated again",
                &[], vec![]);
            if let Some(done) = done {
                let affected = erp_lab::tests_since_last_good_calibration(
                    &eq,
                    &list("work_orders")?,
                    done,
                    record.get("id"),
                )?;
                let n_tests = affected.tests.len();
                if n_tests > 0 {
                    warn(&mut warnings,
                        "{n} laboratory tests used this equipment since its last good calibration ({since}): raise a nonconformity and check their results (ISO/IEC 17025 6.4.9, 7.10)",
                        &[], vec![("n", json!(n_tests)),
                            ("since", affected.since.map_or(json!("–"), |x| json!(iso(x))))]);
                }
            }
        }
        let months = int_of(&eq, "calibration_months");
        if let Some(done) = done.filter(|_| months != 0 && !failed) {
            record.insert(
                "next_calibration_due".into(),
                json!(iso(add_months(done, months)?)),
            );
        }
    }
    set_warnings(record, warnings);
    Ok(())
}

// --------------------------------------------------------------------------- procurement

pub fn required_quotes(value: f64, cfg: &Settings) -> i64 {
    if value >= cfg.get("three_quotes_from") {
        3
    } else if value >= cfg.get("two_quotes_from") {
        2
    } else {
        1
    }
}

pub fn compute_procurement(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let cfg = settings()?;
    let est = py_sum(
        &rows(record, "items")
            .iter()
            .map(|i| num(i, "qty") * num(i, "est_price"))
            .collect::<Vec<_>>(),
    );
    record.insert("est_total".into(), fl(money(est)));
    let quotations: Vec<Record> = rows(record, "quotations").into_iter().cloned().collect();
    let quotes: Vec<&Record> = quotations
        .iter()
        .filter(|q| num_opt(q, "amount").is_some())
        .collect();
    let chosen: Vec<&Record> = quotations.iter().filter(|q| truthy(q, "chosen")).collect();
    if chosen.len() > 1 {
        return Err(error("Choose only one quotation"));
    }
    if quotations
        .iter()
        .any(|q| !truthy(q, "vendor_id") && !truthy(q, "vendor_name"))
    {
        return Err(error("Each quotation needs a vendor"));
    }
    let vendors: HashMap<String, Record> = if quotes.is_empty() {
        HashMap::new()
    } else {
        list("vendors")?
            .into_iter()
            .map(|v| (text(&v, "id"), v))
            .collect()
    };
    let vendor = |q: &Record| -> Option<&Record> {
        q.get("vendor_id")
            .filter(|v| py::truthy(v))
            .and_then(Value::as_str)
            .and_then(|id| vendors.get(id))
    };
    record.insert("quote_count".into(), fl(quotes.len() as f64));
    let lowest = quotes.iter().map(|q| num(q, "amount")).reduce(py_min);
    record.insert("lowest_amount".into(), fl_opt(lowest));
    let pick = chosen.first().copied();
    let chosen_vendor = match pick {
        Some(p) => match vendor(p) {
            Some(v) => py::str_of(&val(v, "name")),
            None => text(p, "vendor_name"),
        },
        None => String::new(),
    };
    record.insert("chosen_vendor".into(), json!(chosen_vendor));
    record.insert(
        "chosen_vendor_id".into(),
        pick.map_or(json!(""), |p| or_value(&[p.get("vendor_id")], json!(""))),
    );
    let chosen_amount = pick.and_then(|p| num_opt(p, "amount"));
    let approved = chosen_amount.unwrap_or(est);
    record.insert("approved_amount".into(), fl(money(approved)));
    let needed = required_quotes(py_max(est, approved), &cfg);
    record.insert("required_quotes".into(), fl(needed as f64));

    if !truthy(record, "items") {
        warn(&mut warnings, "List the items requested", &[], vec![]);
    }
    if (quotes.len() as i64) < needed && !filled(record, "exception_reason") {
        let limit = cfg.value(if needed == 3 {
            "three_quotes_from"
        } else {
            "two_quotes_from"
        });
        warn(&mut warnings,
            "{needed} quotations are needed from {limit}; {got} received. Add quotations or give the reason for fewer.",
            &["limit"], vec![("needed", json!(needed)), ("limit", limit), ("got", json!(quotes.len()))]);
    }
    if !quotes.is_empty() && pick.is_none() {
        warn(&mut warnings, "Mark the chosen quotation", &[], vec![]);
    }
    let pick_vendor_id = pick
        .and_then(|p| get(p, "vendor_id"))
        .filter(|v| py::truthy(v));
    if let Some(id) = pick_vendor_id {
        let inactive = id
            .as_str()
            .and_then(|id| vendors.get(id))
            .is_some_and(|v| matches!(v.get("active"), Some(Value::Bool(false))));
        if inactive {
            warn(
                &mut warnings,
                "The chosen vendor is marked inactive",
                &[],
                vec![],
            );
        }
    }
    let standing = match pick_vendor_id {
        Some(id) => Some(vendor_standing(
            &py::str_of(id),
            &list("vendor_evaluations")?,
            today(),
        )),
        None => None,
    };
    let status = standing
        .as_ref()
        .map_or(String::new(), |st| s(st, "status"));
    record.insert("chosen_vendor_status".into(), json!(status));
    if let Some(st) = &standing {
        if status == "blocked" {
            let score = match st.get("score") {
                Some(Value::Null) | None => json!("–"),
                Some(v) => v.clone(),
            };
            warn(&mut warnings,
                "The chosen vendor is blocked after its evaluation on {date} (score {score}%): choose another vendor",
                &[], vec![("date", or_value(&[st.get("date")], json!(""))), ("score", score)]);
        } else if status == "conditional" {
            warn(&mut warnings,
                "The chosen vendor is conditional after its evaluation on {date}: check the agreed improvement actions",
                &[], vec![("date", or_value(&[st.get("date")], json!("")))]);
        }
        if truthy(st, "reevaluation_overdue") {
            warn(
                &mut warnings,
                "The chosen vendor's re-evaluation was due on {date}",
                &[],
                vec![("date", or_value(&[st.get("next_due")], json!("")))],
            );
        }
    }
    // Conflict of interest: the people choosing the vendor declare any interest in it.
    if pick.is_some() && !truthy(record, "coi_status") {
        warn(
            &mut warnings,
            "Record the conflict-of-interest declaration of the people choosing the vendor",
            &[],
            vec![],
        );
    }
    if is(record, "coi_status", "declared")
        && !(filled(record, "coi_details") && filled(record, "coi_mitigation"))
    {
        warn(
            &mut warnings,
            "Describe the declared conflict of interest and how it is handled",
            &[],
            vec![],
        );
    }
    if let (Some(_), Some(c), Some(l)) = (pick, chosen_amount, lowest) {
        if c > l && !filled(record, "selection_reason") {
            warn(
                &mut warnings,
                "The chosen quotation is not the lowest; give the reason for the choice",
                &[],
                vec![],
            );
        }
    }
    if let Some(budget) = num_opt(record, "budget") {
        if approved > budget {
            warn(
                &mut warnings,
                "Above the budget by {over}",
                &["over"],
                vec![("over", fl(money(approved - budget)))],
            );
        }
    }
    if is(record, "cost_centre", "project") && !truthy(record, "project_id") {
        warn(
            &mut warnings,
            "Choose the project the purchase is charged to",
            &[],
            vec![],
        );
    }
    set_warnings(record, warnings);
    Ok(())
}

/// Received share of the ordered quantity (good receipts only), lines fully received, lines.
pub fn po_lines(record: &Record) -> (f64, i64, usize) {
    let items = rows(record, "items");
    let mut received: HashMap<i64, f64> = HashMap::new();
    for r in rows(record, "receipts") {
        if is(r, "condition", "damaged") {
            continue;
        }
        let line = int_of(r, "line");
        let before = received.get(&line).copied().unwrap_or(0.0);
        received.insert(line, before + num(r, "qty"));
    }
    let got = |line: usize| received.get(&(line as i64)).copied().unwrap_or(0.0);
    let ordered_total = py_sum(&items.iter().map(|i| num(i, "qty")).collect::<Vec<_>>());
    let got_total = py_sum(
        &items
            .iter()
            .enumerate()
            .map(|(k, i)| py_min(got(k + 1), num(i, "qty")))
            .collect::<Vec<_>>(),
    );
    let full = items
        .iter()
        .enumerate()
        .filter(|(k, i)| {
            let q = num(i, "qty");
            got(k + 1) >= q && q > 0.0
        })
        .count() as i64;
    let pct = if ordered_total != 0.0 {
        got_total / ordered_total * 100.0
    } else {
        0.0
    };
    (round(pct, 1), full, items.len())
}

pub fn po_progress(po: &Record) -> String {
    let status = {
        let t = text(po, "status");
        if t.is_empty() {
            "draft".to_string()
        } else {
            t
        }
    };
    if matches!(status.as_str(), "draft" | "cancelled" | "closed") {
        return status;
    }
    if truthy(po, "paid_date") {
        return "paid".into();
    }
    if truthy(po, "invoice_no") || num_opt(po, "invoice_amount").is_some() {
        return "invoiced".into();
    }
    let (pct, full, lines) = po_lines(po);
    if lines != 0 && full == lines as i64 {
        "received".into()
    } else if pct > 0.0 {
        "partly_received".into()
    } else {
        "ordered".into()
    }
}

/// The stored version of this purchase order was already issued (receipts and invoices of an
/// order issued before its vendor was blocked can still be recorded).
fn issued_before(record: &Record) -> AppResult<bool> {
    match records::get_record("purchase_orders", &text(record, "id")) {
        Ok(before) => Ok(is_in(&before, "status", &["issued", "closed"])),
        Err(AppError::NotFound) => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn compute_purchase_order(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let n_items = rows(record, "items").len() as i64;
    if rows(record, "receipts")
        .iter()
        .any(|r| int_of(r, "line") > n_items)
    {
        return Err(error(
            "A goods receipt refers to a PO item number that does not exist",
        ));
    }
    let subtotal = py_sum(
        &rows(record, "items")
            .iter()
            .map(|i| num(i, "qty") * num(i, "unit_price"))
            .collect::<Vec<_>>(),
    );
    let sub = money(subtotal);
    let tax = money(subtotal * num(record, "tax_pct") / 100.0);
    let total = sub + tax;
    record.insert("subtotal".into(), fl(sub));
    record.insert("tax".into(), fl(tax));
    record.insert("total".into(), fl(total));
    let (received_pct, _, _) = po_lines(record);
    record.insert("received_pct".into(), fl(received_pct));
    let pr = record_or_empty("procurements", &text(record, "procurement_id"))?;
    let issuing = is_in(record, "status", &["issued", "closed"]);
    let cancelled = is(record, "status", "cancelled");
    if issuing && !is(&pr, "wf_status", "approved") {
        return Err(error(
            "The procurement card must be approved before the purchase order is issued",
        ));
    }
    if truthy(&pr, "cancelled") && !cancelled {
        warn(
            &mut warnings,
            "The procurement card is cancelled",
            &[],
            vec![],
        );
    }
    if truthy(&pr, "chosen_vendor_id")
        && truthy(record, "vendor_id")
        && !eq_opt(pr.get("chosen_vendor_id"), record.get("vendor_id"))
    {
        warn(
            &mut warnings,
            "The vendor differs from the chosen quotation",
            &[],
            vec![],
        );
    }
    let standing = vendor_standing(
        &text(record, "vendor_id"),
        &list("vendor_evaluations")?,
        today(),
    );
    let date = or_value(&[standing.get("date")], json!(""));
    if is(&standing, "status", "blocked") && !cancelled {
        if issuing && !issued_before(record)? {
            return Err(error("This vendor is blocked after its last evaluation; a purchase order cannot be issued to it"));
        }
        warn(
            &mut warnings,
            "This vendor is blocked after its evaluation on {date}",
            &[],
            vec![("date", date)],
        );
    } else if is(&standing, "status", "conditional") && !cancelled {
        warn(&mut warnings,
            "This vendor is conditional after its evaluation on {date}: check the agreed improvement actions",
            &[], vec![("date", date)]);
    }
    // Segregation of duties: the person who approved the request does not also raise the order.
    let approver = rows(&pr, "wf_history")
        .iter()
        .rev()
        .find(|h| is(h, "action", "approve"))
        .map(|h| text(h, "by").to_lowercase())
        .unwrap_or_default();
    if !approver.is_empty() && approver == text(record, "created_by").to_lowercase() {
        warn(&mut warnings,
            "The person who approved the procurement card also raised this purchase order: have another person raise or check it (segregation of duties)",
            &[], vec![]);
    }
    if !pr.is_empty() && !cancelled {
        let others: Vec<f64> = list("purchase_orders")?
            .iter()
            .filter(|p| {
                eq_opt(p.get("procurement_id"), pr.get("id"))
                    && !eq_opt(p.get("id"), record.get("id"))
                    && !is(p, "status", "cancelled")
            })
            .map(|p| num(p, "total"))
            .collect();
        let ordered = total + Sum::of(&others).f();
        let approved = num(&pr, "approved_amount");
        if ordered > approved + 0.5 {
            warn(
                &mut warnings,
                "Purchase orders exceed the approved amount by {over}",
                &["over"],
                vec![("over", fl(money(ordered - approved)))],
            );
        }
    }
    let invoice = num_opt(record, "invoice_amount");
    if let Some(inv) = invoice {
        if (inv - total).abs() > 0.5 {
            warn(
                &mut warnings,
                "The invoice amount differs from the PO total by {diff}",
                &["diff"],
                vec![("diff", fl(money(inv - total)))],
            );
        }
    }
    if (invoice.is_some() || truthy(record, "invoice_no")) && received_pct < 100.0 {
        warn(
            &mut warnings,
            "Invoice entered before all goods were received",
            &[],
            vec![],
        );
    }
    if truthy(record, "paid_date") && invoice.is_none() {
        warn(
            &mut warnings,
            "Enter the invoice before marking it paid",
            &[],
            vec![],
        );
    }
    let progress = po_progress(record);
    record.insert("progress".into(), json!(progress));
    set_warnings(record, warnings);
    Ok(())
}

pub const PROCUREMENT_STAGES: [&str; 9] = [
    "request",
    "approval",
    "approved",
    "ordered",
    "partly_received",
    "received",
    "invoiced",
    "paid",
    "cancelled",
];

/// Where a procurement card stands across its purchase orders (live).
pub fn procurement_status(pr: &Record, pos: &[Record]) -> Record {
    let mine: Vec<&Record> = pos
        .iter()
        .filter(|p| eq_opt(p.get("procurement_id"), pr.get("id")) && !is(p, "status", "cancelled"))
        .collect();
    let issued: Vec<&Record> = mine
        .iter()
        .copied()
        .filter(|p| !is(p, "status", "draft"))
        .collect();
    let progress: Vec<String> = issued.iter().map(|p| po_progress(p)).collect();
    let all_in = |set: &[&str]| progress.iter().all(|p| set.contains(&p.as_str()));
    let wf = or_value(&[pr.get("wf_status")], json!("draft"));
    let wf_is = |set: &[&str]| wf.as_str().is_some_and(|w| set.contains(&w));
    let stage = if truthy(pr, "cancelled") {
        "cancelled"
    } else if wf_is(&["draft", "returned"]) {
        "request"
    } else if wf_is(&["submitted", "reviewed"]) {
        "approval"
    } else if issued.is_empty() {
        "approved"
    } else if all_in(&["paid", "closed"]) {
        "paid"
    } else if all_in(&["invoiced", "paid", "closed"]) {
        "invoiced"
    } else if all_in(&["received", "invoiced", "paid", "closed"]) {
        "received"
    } else if progress.iter().any(|p| p != "ordered") {
        "partly_received"
    } else {
        "ordered"
    };
    let total_of = |items: Vec<&&Record>, key: &str| {
        money(py_sum(
            &items.iter().map(|p| num(p, key)).collect::<Vec<_>>(),
        ))
    };
    json_map(json!({
        "id": val(pr, "id"), "number": val(pr, "number"), "title": val(pr, "title"), "stage": stage,
        "wf_status": wf,
        "approved_amount": num(pr, "approved_amount"),
        "ordered": total_of(issued.iter().collect(), "total"),
        "invoiced": total_of(issued.iter().collect(), "invoice_amount"),
        "paid": total_of(issued.iter().filter(|p| truthy(p, "paid_date")).collect(), "invoice_amount"),
        "orders": mine.iter().map(|p| json!({"id": val(p, "id"), "number": val(p, "number"),
            "progress": po_progress(p), "total": num(p, "total")})).collect::<Vec<_>>(),
        "warning_count": int_of(pr, "warning_count"),
    }))
}

// --------------------------------------------------------------------------- fixed assets

/// A tax group: useful life in years, straight-line rate %, declining-balance rate % (`None` for
/// buildings). PMK 72 Tahun 2023 Pasal 2 ayat (3) / UU PPh Pasal 11 ayat (6).
pub const TAX_TABLE: [(&str, i64, f64, Option<f64>); 7] = [
    ("g1", 4, 25.0, Some(50.0)),
    ("g2", 8, 12.5, Some(25.0)),
    ("g3", 16, 6.25, Some(12.5)),
    ("g4", 20, 5.0, Some(10.0)),
    ("building_permanent", 20, 5.0, None),
    ("building_nonpermanent", 10, 10.0, None),
    ("none", 0, 0.0, None),
];

/// Suggested tax group per asset category (reading of the PMK 72/2023 annex; the company's tax
/// adviser confirms the group of each asset). Shown in the form, never applied silently.
pub const SUGGESTED_GROUP: [(&str, &str); 10] = [
    ("land", "none"),
    ("building_permanent", "building_permanent"),
    ("building_nonpermanent", "building_nonpermanent"),
    ("drilling", "g2"),
    ("instruments", "g1"),
    ("lab", "g1"),
    ("vehicle", "g2"),
    ("office_it", "g1"),
    ("furniture", "g1"),
    ("other", "g3"),
];

fn tax_group(name: &str) -> (i64, f64, Option<f64>) {
    let row = TAX_TABLE
        .iter()
        .find(|(k, ..)| *k == name)
        .unwrap_or(&TAX_TABLE[6]);
    (row.1, row.2, row.3)
}

/// Months from the start month to the end month, both counted in full.
fn months_through(start: NaiveDate, end: NaiveDate) -> i64 {
    i64::from(end.year() - start.year()) * 12 + i64::from(end.month()) - i64::from(start.month())
        + 1
}

/// One year of a depreciation schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct DepRow {
    pub year: i32,
    pub months: i64,
    pub opening: f64,
    pub dep: f64,
    pub accumulated: f64,
    pub closing: f64,
}

/// A useful life in years: an integer from the tax table or a float entered for the books.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Life {
    Years(i64),
    Float(f64),
}

impl Life {
    pub fn f(self) -> f64 {
        match self {
            Life::Years(y) => y as f64,
            Life::Float(x) => x,
        }
    }

    pub fn value(self) -> Value {
        match self {
            Life::Years(y) => json!(y),
            Life::Float(x) => fl(x),
        }
    }

    /// `life or None`.
    pub fn or_none(self) -> Value {
        if self.f() == 0.0 {
            Value::Null
        } else {
            self.value()
        }
    }

    /// `round(life * 12)` as an integer.
    fn months(self) -> i64 {
        match self {
            Life::Years(y) => y * 12,
            Life::Float(x) => py_round(x * 12.0, 0) as i64,
        }
    }
}

/// Yearly schedule (calendar years). Full-month convention: the month of acquisition and the
/// month of disposal count in full. Straight line spreads cost − residual evenly over the months
/// of the useful life; declining balance applies the rate to the opening book value (pro rata for
/// a part year) and depreciates what is left down to the residual in the year the life ends.
pub fn depreciation_rows(
    cost: f64,
    start: NaiveDate,
    life_years: Life,
    method: &str,
    rate_pct: f64,
    residual: f64,
    stop: Option<NaiveDate>,
) -> Vec<DepRow> {
    if cost <= 0.0 || life_years.f() <= 0.0 || method == "none" {
        return Vec::new();
    }
    let residual = py_min(py_max(residual, 0.0), cost);
    let life = life_years.months().max(1);
    let total = match stop {
        None => life,
        Some(stop) => life.min(months_through(start, stop)).max(0),
    };
    let monthly = (cost - residual) / life as f64;
    let mut rows = Vec::new();
    let (mut nbv, mut used, mut year) = (cost, 0i64, start.year());
    while used < total {
        let available = if year == start.year() {
            12 - i64::from(start.month()) + 1
        } else {
            12
        };
        let months = available.min(total - used);
        let ends_here = used + months >= life;
        let dep = if ends_here {
            nbv - residual
        } else if method == "straight_line" {
            money(monthly * months as f64)
        } else {
            py_min(
                money(nbv * rate_pct / 100.0 * months as f64 / 12.0),
                nbv - residual,
            )
        };
        let dep = py_max(0.0, dep);
        let opening = nbv;
        nbv -= dep;
        used += months;
        rows.push(DepRow {
            year,
            months,
            opening,
            dep,
            accumulated: cost - nbv,
            closing: nbv,
        });
        year += 1;
    }
    rows
}

/// Accumulated depreciation through the month of `when` (that month counted in full).
pub fn accumulated_at(rows: &[DepRow], start: NaiveDate, when: NaiveDate) -> f64 {
    let mut acc = 0.0;
    for r in rows {
        if r.year < when.year() {
            acc += r.dep;
        } else if r.year == when.year() {
            let first = if r.year == start.year() {
                i64::from(start.month())
            } else {
                1
            };
            let elapsed = r.months.min(i64::from(when.month()) - first + 1).max(0);
            acc += if r.months != 0 {
                r.dep * elapsed as f64 / r.months as f64
            } else {
                0.0
            };
        }
    }
    money(acc)
}

pub const ASSET_NOTES: [&str; 11] = [
    "Tax depreciation follows PMK 72 Tahun 2023 Pasal 2 (UU PPh Pasal 11 as amended by UU HPP): non-building groups 1–4 have useful lives of 4, 8, 16 and 20 years, straight-line rates of 25%, 12.5%, 6.25% and 5%, or declining-balance rates of 50%, 25%, 12.5% and 10%.",
    "Permanent buildings: 20 years, 5% a year; non-permanent buildings: 10 years, 10% a year; buildings use the straight-line method only.",
    "Depreciation starts in the month the cost is incurred (PMK 72/2023 Pasal 5); that month counts in full, so an asset acquired in October has 3 months in its first year.",
    "Declining balance: the rate applies to the remaining book value, pro rata for a part year; at the end of the useful life the remaining book value is depreciated at once (PMK 72/2023 Pasal 2 ayat 2).",
    "Tax depreciation has no residual value: the asset is depreciated to zero. Years are calendar years.",
    "Book depreciation follows PSAK 216 Aset Tetap (formerly PSAK 16): cost less residual value over the useful life, from when the asset is available for use; the same full-month convention keeps the book and tax schedules comparable.",
    "Double declining balance uses twice the straight-line rate (2 ÷ useful life) and stops at the residual value.",
    "On disposal, depreciation runs to the end of the month of disposal; the gain or loss is the proceeds less the book value at that date (for tax, PMK 72/2023 Pasal 8: the tax book value is a loss and the proceeds are income).",
    "Land is not depreciated.",
    "Impairment (PSAK 236 Penurunan Nilai Aset, formerly PSAK 48; IAS 36 paragraphs 9 and 12): at each reporting date check for signs that the asset may be impaired, such as physical damage or obsolescence, the asset becoming idle, worse economic performance than expected, a decline in its value, or adverse changes in technology, market or law. When there is a sign, estimate the recoverable amount.",
    "When a recoverable amount below the book value is entered, the difference is shown as an indicated impairment loss. It is not deducted in the schedules above: the accountant books it and adjusts the later depreciation.",
];

pub const IMPAIRMENT_INDICATORS: [(&str, &str); 6] = [
    (
        "value_decline",
        "Market value fell clearly more than expected",
    ),
    (
        "adverse_change",
        "Adverse change in technology, market, economy or law",
    ),
    (
        "interest_rates",
        "Higher market interest rates or required returns",
    ),
    ("damage_obsolete", "Physical damage or obsolescence"),
    (
        "idle_or_disposal",
        "Idle, restructured or to be disposed of early",
    ),
    (
        "poor_performance",
        "Economic performance worse than expected",
    ),
];

/// Book value less the recoverable amount entered, when positive (information for the
/// accountant).
pub fn impairment_indicated(record: &Record, book_value: f64, disposed: bool) -> Option<f64> {
    let recoverable = num_opt(record, "recoverable_amount")?;
    if disposed {
        return None;
    }
    Some(money(py_max(0.0, book_value - recoverable)))
}

/// Tax and book schedules of an asset and its values as of a date.
#[derive(Debug, Clone)]
pub struct AssetFigures {
    pub as_of: NaiveDate,
    pub tax_life: i64,
    pub tax_rate: f64,
    pub tax_method: String,
    pub book_life: Life,
    pub book_rate: f64,
    pub book_method: String,
    pub residual: f64,
    pub tax_rows: Vec<DepRow>,
    pub book_rows: Vec<DepRow>,
    pub accumulated_tax: f64,
    pub tax_value: f64,
    pub accumulated_book: f64,
    pub book_value: f64,
    pub dep_year_tax: f64,
    pub dep_year_book: f64,
    pub disposed: bool,
    pub gain_loss_book: Option<f64>,
    pub gain_loss_tax: Option<f64>,
    pub status: &'static str,
}

/// Tax and book schedules and the values as of a date (default today, or the disposal date).
pub fn asset_figures(record: &Record, as_of: Option<NaiveDate>) -> AssetFigures {
    let start = date_of(record, "acquisition_date");
    let cost = num(record, "cost");
    let group = {
        let g = text(record, "tax_group");
        if g.is_empty() {
            "none".to_string()
        } else {
            g
        }
    };
    let (life_tax, sl_rate, db_rate) = tax_group(&group);
    let mut tax_method = {
        let m = text(record, "tax_method");
        if m.is_empty() {
            "straight_line".to_string()
        } else {
            m
        }
    };
    if tax_method == "declining" && db_rate.is_none() {
        tax_method = "straight_line".into();
    }
    let tax_rate = match db_rate {
        Some(db) if tax_method == "declining" => db,
        _ => sl_rate,
    };
    let book_method = {
        let m = text(record, "book_method");
        if m.is_empty() {
            "same_as_tax".to_string()
        } else {
            m
        }
    };
    let residual = num(record, "residual_value");
    let book_life = match num_opt(record, "book_life_years") {
        Some(x) if x != 0.0 => Life::Float(x),
        _ => Life::Years(life_tax),
    };
    let rate_for = |life: Life, k: f64| if life.f() != 0.0 { k / life.f() } else { 0.0 };
    let (b_method, b_life, b_rate, b_residual) = match book_method.as_str() {
        "same_as_tax" => (
            if life_tax != 0 {
                tax_method.clone()
            } else {
                "none".into()
            },
            Life::Years(life_tax),
            tax_rate,
            0.0,
        ),
        "declining" => (
            "declining".to_string(),
            book_life,
            rate_for(book_life, 200.0),
            residual,
        ),
        "straight_line" => (
            "straight_line".to_string(),
            book_life,
            rate_for(book_life, 100.0),
            residual,
        ),
        _ => ("none".to_string(), Life::Float(0.0), 0.0, 0.0),
    };
    let disposal = date_of(record, "disposal_date");
    let mut when = as_of.unwrap_or_else(today);
    let disposed = disposal.is_some_and(|x| x <= when);
    if let (true, Some(x)) = (disposed, disposal) {
        when = x;
    }
    let tax_method_used = if life_tax != 0 {
        tax_method.as_str()
    } else {
        "none"
    };
    let (tax_rows, book_rows, acc_tax, acc_book) = match start {
        Some(start) => {
            let tax_rows = depreciation_rows(
                cost,
                start,
                Life::Years(life_tax),
                tax_method_used,
                tax_rate,
                0.0,
                disposal,
            );
            let book_rows =
                depreciation_rows(cost, start, b_life, &b_method, b_rate, b_residual, disposal);
            let acc_tax = accumulated_at(&tax_rows, start, when);
            let acc_book = accumulated_at(&book_rows, start, when);
            (tax_rows, book_rows, acc_tax, acc_book)
        }
        None => (Vec::new(), Vec::new(), 0.0, 0.0),
    };
    let year_of = |rows: &[DepRow]| {
        rows.iter()
            .find(|r| r.year == when.year())
            .map_or(0.0, |r| r.dep)
    };
    let tax_value = money(cost - acc_tax);
    let book_value = money(cost - acc_book);
    let (gain_loss_book, gain_loss_tax) = if disposed {
        let proceeds = num(record, "disposal_proceeds");
        (
            Some(money(proceeds - book_value)),
            Some(money(proceeds - tax_value)),
        )
    } else {
        (None, None)
    };
    let status = if disposed {
        "disposed"
    } else if b_method == "none" && tax_rows.is_empty() {
        "not_depreciated"
    } else if !book_rows.is_empty() && acc_book >= cost - b_residual - 0.5 {
        "fully_depreciated"
    } else {
        "active"
    };
    AssetFigures {
        as_of: when,
        tax_life: life_tax,
        tax_rate,
        tax_method,
        book_life: b_life,
        book_rate: round(b_rate, 4),
        book_method: b_method,
        residual: b_residual,
        dep_year_tax: year_of(&tax_rows),
        dep_year_book: year_of(&book_rows),
        tax_rows,
        book_rows,
        accumulated_tax: acc_tax,
        tax_value,
        accumulated_book: acc_book,
        book_value,
        disposed,
        gain_loss_book,
        gain_loss_tax,
        status,
    }
}

/// `tax_rate or None`.
fn rate_or_none(x: f64) -> Value {
    if x == 0.0 {
        Value::Null
    } else {
        fl(x)
    }
}

/// The depreciation schedules in the worksheet result format.
pub fn asset_schedule_result(record: &Record, as_of: Option<NaiveDate>) -> Value {
    let fig = asset_figures(record, as_of);
    let cost = num(record, "cost");
    let rows_of = |rows: &[DepRow]| -> Vec<Vec<Value>> {
        rows.iter()
            .map(|r| {
                vec![
                    json!(r.year.to_string()),
                    fl(r.months as f64),
                    fl(money(r.opening)),
                    fl(money(r.dep)),
                    fl(money(r.accumulated)),
                    fl(money(r.closing)),
                ]
            })
            .collect()
    };
    let cols = [
        "Year",
        "Months",
        "Opening book value (IDR)",
        "Depreciation (IDR)",
        "Accumulated (IDR)",
        "Closing book value (IDR)",
    ];
    let key = ["Year", "Depreciation (IDR)", "Closing book value (IDR)"];
    let mut tables = Vec::new();
    if !fig.book_rows.is_empty() {
        tables.push(table(
            "Book depreciation schedule (PSAK 216)",
            &cols,
            rows_of(&fig.book_rows),
            Some(&key),
            None,
        ));
    }
    if !fig.tax_rows.is_empty() {
        tables.push(table(
            "Tax depreciation schedule (PMK 72/2023)",
            &cols,
            rows_of(&fig.tax_rows),
            Some(&key),
            None,
        ));
    }
    let idr = |label: &str, x: f64| item(label, fl(x), "IDR");
    let mut values: Vec<Item> = vec![
        idr("Acquisition cost", money(cost)),
        idr("Accumulated depreciation (books)", fig.accumulated_book),
        idr("Book value", fig.book_value),
        idr("Depreciation this year (books)", fig.dep_year_book),
        idr("Accumulated depreciation (tax)", fig.accumulated_tax),
        idr("Tax book value", fig.tax_value),
        idr("Depreciation this year (tax)", fig.dep_year_tax),
    ];
    if fig.disposed {
        values.push(idr("Proceeds", money(num(record, "disposal_proceeds"))));
        values.push(item(
            "Gain / loss on disposal (books)",
            fl_opt(fig.gain_loss_book),
            "IDR",
        ));
        values.push(item(
            "Gain / loss on disposal (tax)",
            fl_opt(fig.gain_loss_tax),
            "IDR",
        ));
    }
    if let Some(loss) =
        impairment_indicated(record, fig.book_value, fig.disposed).filter(|x| *x != 0.0)
    {
        values.push(idr("Impairment loss indicated (not in the schedule)", loss));
    }
    let summary = vec![
        item(
            "Tax useful life",
            if fig.tax_life != 0 {
                json!(fig.tax_life)
            } else {
                Value::Null
            },
            "years",
        ),
        item("Tax rate", rate_or_none(fig.tax_rate), "%/year"),
        item("Book useful life", fig.book_life.or_none(), "years"),
    ];
    Calc {
        summary,
        values,
        tables,
        notes: ASSET_NOTES.iter().map(|x| x.to_string()).collect(),
        method: "PMK 72 Tahun 2023; PSAK 216".into(),
        ..Calc::default()
    }
    .to_value()
}

pub fn compute_fixed_asset(record: &mut Record) -> AppResult<()> {
    unique("fixed_assets", record, "code", "Asset code")?;
    if is(record, "tax_method", "declining") && text(record, "tax_group").starts_with("building") {
        return Err(error(
            "Buildings are depreciated with the straight-line method only",
        ));
    }
    let (acquired, disposed) = (
        date_of(record, "acquisition_date"),
        date_of(record, "disposal_date"),
    );
    if let (Some(a), Some(x)) = (acquired, disposed) {
        if x < a {
            return Err(error("Disposed on is before acquired on"));
        }
    }
    if num(record, "residual_value") > num(record, "cost") {
        return Err(error("The residual value cannot be more than the cost"));
    }
    if disposed.is_some() && !truthy(record, "disposal_type") {
        return Err(error("Choose how the asset was disposed of"));
    }
    let fig = asset_figures(record, None);
    let set = |record: &mut Record, key: &str, value: Value| {
        record.insert(key.into(), value);
    };
    set(
        record,
        "tax_life_years",
        if fig.tax_life != 0 {
            json!(fig.tax_life)
        } else {
            Value::Null
        },
    );
    set(record, "tax_rate_pct", rate_or_none(fig.tax_rate));
    set(record, "book_life", fig.book_life.or_none());
    set(record, "dep_year_book", fl(fig.dep_year_book));
    set(record, "accumulated_book", fl(fig.accumulated_book));
    set(record, "book_value", fl(fig.book_value));
    set(record, "dep_year_tax", fl(fig.dep_year_tax));
    set(record, "accumulated_tax", fl(fig.accumulated_tax));
    set(record, "tax_value", fl(fig.tax_value));
    set(record, "gain_loss_book", fl_opt(fig.gain_loss_book));
    set(record, "gain_loss_tax", fl_opt(fig.gain_loss_tax));
    set(record, "as_of", json!(iso(fig.as_of)));
    set(record, "asset_status", json!(fig.status));
    let loss = impairment_indicated(record, fig.book_value, fig.disposed);
    set(record, "impairment_loss", fl_opt(loss));
    let schedule = asset_schedule_result(record, None);
    set(record, "schedule", schedule);
    Ok(())
}

// --------------------------------------------------------------------------- performance cards

/// Behaviour score 1–5 as a percentage on the same scale as KPI achievement (3 = meets = 100%).
pub fn competency_pct(score: i64) -> Option<f64> {
    match score {
        1 => Some(60.0),
        2 => Some(80.0),
        3 => Some(100.0),
        4 => Some(110.0),
        5 => Some(120.0),
        _ => None,
    }
}

/// Rating bands on the final score; the limits sit halfway between the behaviour score steps.
pub const RATING_BANDS: [(f64, &str); 5] = [
    (115.0, "outstanding"),
    (105.0, "very_good"),
    (90.0, "good"),
    (70.0, "needs_improvement"),
    (f64::NEG_INFINITY, "unsatisfactory"),
];

pub fn rating_label(rating: &str) -> &'static str {
    match rating {
        "outstanding" => "Exceptional",
        "very_good" => "Very good",
        "good" => "Good",
        "needs_improvement" => "Needs improvement",
        "unsatisfactory" => "Unsatisfactory",
        _ => "",
    }
}

fn perspective_label(p: &str) -> String {
    match p {
        "financial" => "Financial",
        "customer" => "Customer",
        "internal" => "Internal process",
        "learning" => "Learning & growth",
        other => other,
    }
    .to_string()
}

/// Achievement in %: actual ÷ target when higher is better; (2 − actual ÷ target) when lower is
/// better (floored at 0). A zero target works only when lower is better (e.g. zero accidents):
/// 100% when the actual is zero or less, else 0%. Capped at `cap`.
pub fn kpi_achievement(target: f64, actual: f64, polarity: &str, cap: f64) -> AppResult<f64> {
    let pct = if polarity == "lower" {
        if target == 0.0 {
            if actual <= 0.0 {
                100.0
            } else {
                0.0
            }
        } else {
            py_max(0.0, (2.0 - actual / target) * 100.0)
        }
    } else {
        if target == 0.0 {
            return Err(error("A KPI with target 0 must be lower is better"));
        }
        py_max(0.0, actual / target * 100.0)
    };
    Ok(py_min(pct, cap))
}

pub fn rating_for(score: f64) -> &'static str {
    RATING_BANDS
        .iter()
        .find(|(limit, _)| score >= *limit)
        .map_or("unsatisfactory", |(_, name)| name)
}

fn period_label(record: &Record) -> String {
    let Some(start) = date_of(record, "period_start") else {
        return String::new();
    };
    if is(record, "period_type", "semester") {
        format!(
            "{} S{}",
            start.year(),
            if start.month() <= 6 { 1 } else { 2 }
        )
    } else if is(record, "period_type", "quarter") {
        format!("{} Q{}", start.year(), (start.month() - 1) / 3 + 1)
    } else {
        start.year().to_string()
    }
}

fn opt_round(x: Option<f64>, n: i32) -> Value {
    x.map_or(Value::Null, |x| fl(round(x, n)))
}

pub fn compute_performance(record: &mut Record) -> AppResult<()> {
    let (ps, pe) = (
        date_of(record, "period_start"),
        date_of(record, "period_end"),
    );
    if let (Some(ps), Some(pe)) = (ps, pe) {
        if pe < ps {
            return Err(error("Period to is before period from"));
        }
    }
    let who = py::str_of(&or_value(
        &[record.get("employee_name"), record.get("employee")],
        json!(""),
    ));
    let title = format!("{who} – {}", period_label(record));
    record.insert(
        "title".into(),
        json!(title.trim_matches(|c| c == ' ' || c == '–')),
    );
    let cap = match num_opt(record, "cap_pct") {
        Some(x) if x != 0.0 => x,
        _ => 120.0,
    };
    let kpis: Vec<Record> = rows(record, "kpis").into_iter().cloned().collect();
    let comps: Vec<Record> = rows(record, "competencies").into_iter().cloned().collect();
    let has_kpis = truthy(record, "kpis");
    let has_comps = truthy(record, "competencies");
    let kw = Sum::of(&kpis.iter().map(|k| num(k, "weight")).collect::<Vec<_>>());
    let cw = Sum::of(&comps.iter().map(|c| num(c, "weight")).collect::<Vec<_>>());
    record.insert("kpi_weight_total".into(), kw.round(4));
    record.insert("competency_weight_total".into(), cw.round(4));
    if has_kpis && (round(kw.f(), 4) - 100.0).abs() > 0.01 {
        return Err(error("KPI weights must add up to 100%"));
    }
    if has_comps && (round(cw.f(), 4) - 100.0).abs() > 0.01 {
        return Err(error("Competency weights must add up to 100%"));
    }

    let mut kpi_rows: Vec<Vec<Value>> = Vec::new();
    let mut kpi_score = 0.0;
    let mut kpi_done = true;
    let mut by_perspective: Vec<(String, [f64; 2])> = Vec::new();
    for k in &kpis {
        let actual = num_opt(k, "actual");
        let weight = num(k, "weight");
        let persp = text(k, "perspective");
        let at = match by_perspective.iter().position(|(p, _)| *p == persp) {
            Some(i) => i,
            None => {
                by_perspective.push((persp.clone(), [0.0, 0.0]));
                by_perspective.len() - 1
            }
        };
        by_perspective[at].1[0] += weight;
        let (ach, weighted) = match actual {
            None => {
                kpi_done = false;
                (None, None)
            }
            Some(actual) => {
                let polarity = {
                    let p = text(k, "polarity");
                    if p.is_empty() {
                        "higher".to_string()
                    } else {
                        p
                    }
                };
                let ach = kpi_achievement(num(k, "target"), actual, &polarity, cap)?;
                let weighted = ach * weight / 100.0;
                kpi_score += weighted;
                by_perspective[at].1[1] += weighted;
                (Some(ach), Some(weighted))
            }
        };
        kpi_rows.push(vec![
            json!(perspective_label(&persp)),
            val(k, "kpi"),
            or_value(&[k.get("unit")], json!("")),
            fl_opt(num_opt(k, "target")),
            fl_opt(actual),
            json!(if is(k, "polarity", "lower") {
                "Lower is better"
            } else {
                "Higher is better"
            }),
            fl(weight),
            opt_round(ach, 1),
            opt_round(weighted, 2),
        ]);
    }

    let mut comp_rows: Vec<Vec<Value>> = Vec::new();
    let mut comp_score = 0.0;
    let mut comp_done = true;
    for c in &comps {
        let score = if truthy(c, "score") {
            int_of(c, "score")
        } else {
            0
        };
        let weight = num(c, "weight");
        let (pct, weighted) = match competency_pct(score) {
            None => {
                comp_done = false;
                (None, None)
            }
            Some(p) => {
                let pct = py_min(p, cap);
                let weighted = pct * weight / 100.0;
                comp_score += weighted;
                (Some(pct), Some(weighted))
            }
        };
        comp_rows.push(vec![
            val(c, "competency"),
            fl(weight),
            if score != 0 {
                fl(score as f64)
            } else {
                Value::Null
            },
            fl_opt(pct),
            opt_round(weighted, 2),
        ]);
    }

    let mut share = num_opt(record, "kpi_share_pct").unwrap_or(70.0);
    if !has_comps {
        share = 100.0;
    } else if !has_kpis {
        share = 0.0;
    }
    let complete = (has_kpis || has_comps) && kpi_done && comp_done;
    let kpi_value = (has_kpis && kpi_done).then(|| round(kpi_score, 2));
    let comp_value = (has_comps && comp_done).then(|| round(comp_score, 2));
    record.insert("kpi_score".into(), fl_opt(kpi_value));
    record.insert("competency_score".into(), fl_opt(comp_value));
    let final_score = complete.then(|| {
        round(
            kpi_score * share / 100.0 + comp_score * (100.0 - share) / 100.0,
            2,
        )
    });
    record.insert("final_score".into(), fl_opt(final_score));
    let rating = final_score.map_or("", rating_for);
    record.insert("rating".into(), json!(rating));

    let filled_kpi = kpis
        .iter()
        .filter(|k| num_opt(k, "actual").is_some())
        .count();
    let filled_comp = comps.iter().filter(|c| truthy(c, "score")).count();
    let mut tables = Vec::new();
    if !kpi_rows.is_empty() {
        tables.push(table(
            "KPIs",
            &[
                "Perspective",
                "KPI",
                "Unit",
                "Target",
                "Actual",
                "Polarity",
                "Weight (%)",
                "Achievement (%)",
                "Weighted score",
            ],
            kpi_rows,
            Some(&["KPI", "Weight (%)", "Achievement (%)", "Weighted score"]),
            None,
        ));
        tables.push(table(
            "Balanced scorecard perspectives",
            &["Perspective", "Weight (%)", "Weighted score"],
            by_perspective
                .iter()
                .map(|(p, v)| {
                    vec![
                        json!(perspective_label(p)),
                        fl(round(v[0], 2)),
                        fl(round(v[1], 2)),
                    ]
                })
                .collect(),
            None,
            None,
        ));
    }
    if !comp_rows.is_empty() {
        tables.push(table(
            "Behaviour & competencies",
            &[
                "Competency / behaviour",
                "Weight (%)",
                "Score (1–5)",
                "Score (%)",
                "Weighted score",
            ],
            comp_rows,
            Some(&["Competency / behaviour", "Score (1–5)", "Weighted score"]),
            None,
        ));
    }
    let mut summary = Vec::new();
    if let Some(f) = final_score {
        summary.push(item("Final score", fl(f), "%"));
    }
    summary.push(item("KPI score", fl_opt(kpi_value), "%"));
    summary.push(item("Competency score", fl_opt(comp_value), "%"));
    let label = rating_label(rating);
    let values = vec![
        item(
            "Rating",
            if label.is_empty() {
                Value::Null
            } else {
                json!(label)
            },
            "",
        ),
        item(
            "KPIs with an actual",
            json!(format!("{filled_kpi}/{}", kpis_len(record))),
            "",
        ),
        item(
            "Competencies scored",
            json!(format!("{filled_comp}/{}", comps_len(record))),
            "",
        ),
        item("Share of KPIs in the final score (%)", fl(share), ""),
        item("Achievement cap per KPI (%)", fl(cap), ""),
    ];
    let scorecard = Calc {
        summary,
        values,
        tables,
        notes: [
            "Achievement when higher is better = actual ÷ target × 100%; when lower is better = (2 − actual ÷ target) × 100%, not below 0%.",
            "A KPI with target 0 must be lower is better: 100% when the actual is 0, otherwise 0%.",
            "Each KPI's achievement is capped (120% unless set otherwise); weighted score = achievement × weight.",
            "Behaviour scores: 1 = 60%, 2 = 80%, 3 (meets expectations) = 100%, 4 = 110%, 5 = 120%.",
            "Final score = KPI score × KPI share + competency score × (100% − KPI share).",
            "Rating: 115% and above Exceptional; 105–115% Very good; 90–105% Good; 70–90% Needs improvement; below 70% Unsatisfactory.",
            "The final score and rating appear once every KPI has an actual and every competency a score.",
        ]
        .iter()
        .map(|x| x.to_string())
        .collect(),
        method: "Balanced scorecard KPIs and behavioural competencies".into(),
        ..Calc::default()
    }
    .to_value();
    record.insert("scorecard".into(), scorecard);
    Ok(())
}

fn kpis_len(record: &Record) -> usize {
    rows(record, "kpis").len()
}

fn comps_len(record: &Record) -> usize {
    rows(record, "competencies").len()
}

// --------------------------------------------------------------------------- overview

fn count_into(map: &mut Map<String, Value>, key: &str) {
    let before = map.get(key).and_then(Value::as_i64).unwrap_or(0);
    map.insert(key.to_string(), json!(before + 1));
}

fn sum_money(xs: Vec<f64>) -> f64 {
    money(py_sum(&xs))
}

/// Operations figures for the management dashboard, built from the records this user may see.
/// A section is `null` when the role cannot read its records.
pub fn overview(role: &str, email: &str, today: Option<NaiveDate>) -> AppResult<Value> {
    let today = today.unwrap_or_else(self::today);
    let visible = |name: &str| -> AppResult<Option<Vec<Record>>> {
        let Some(entity) = entities::get(name) else {
            return Ok(None);
        };
        if !records::can_read(entity, role) {
            return Ok(None);
        }
        Ok(Some(
            records::list_records(name)?
                .into_iter()
                .filter(|r| records::can_see(entity, role, r, email))
                .collect(),
        ))
    };
    let year = today.year().to_string();
    let mut out = Map::new();
    out.insert("as_of".into(), json!(iso(today)));

    if visible("equipment")?.is_none() {
        out.insert("equipment".into(), Value::Null);
        out.insert("maintenance".into(), Value::Null);
    } else {
        let board = equipment_board(Some(today))?;
        let mut by_status = Map::new();
        for b in &board {
            count_into(&mut by_status, &s(b, "status"));
        }
        let live: Vec<&Record> = board
            .iter()
            .filter(|b| !is(b, "status", "disposed"))
            .collect();
        let mobilised = by_status
            .get("mobilised")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        out.insert("equipment".into(), json!({
            "total": board.len(), "by_status": by_status,
            "utilisation_pct": if live.is_empty() { Value::Null } else { fl(round(mobilised as f64 / live.len() as f64 * 100.0, 1)) },
        }));
        let orders = visible("work_orders")?.unwrap_or_default();
        let open_orders: Vec<&Record> = orders
            .iter()
            .filter(|w| is_in(w, "status", &OPEN_WO))
            .collect();
        let done_this_year: Vec<&Record> = orders
            .iter()
            .filter(|w| {
                is(w, "status", "completed") && text(w, "completed_date").starts_with(&year)
            })
            .collect();
        let live_count =
            |key: &str, set: &[&str]| live.iter().filter(|b| is_in(b, key, set)).count();
        let mut open_by_type = Map::new();
        for k in ["preventive", "corrective", "calibration", "inspection"] {
            open_by_type.insert(
                k.into(),
                json!(open_orders.iter().filter(|w| is(w, "type", k)).count()),
            );
        }
        let downtime = Sum::of(
            &done_this_year
                .iter()
                .map(|w| num(w, "downtime"))
                .collect::<Vec<_>>(),
        );
        let mut maintenance = json_map(json!({
            "calibration_overdue": live_count("calibration_status", &["overdue", "missing"]),
            "calibration_due_soon": live_count("calibration_status", &["due_soon"]),
            "service_overdue": live_count("service_status", &["overdue", "missing"]),
            "service_due_soon": live_count("service_status", &["due_soon"]),
            "open_work_orders": open_orders.len(),
            "open_by_type": open_by_type,
            "urgent_open": open_orders.iter().filter(|w| is(w, "priority", "urgent")).count(),
            "downtime_days_year": downtime.round(1),
            "cost_year": sum_money(done_this_year.iter().map(|w| num(w, "total_cost")).collect()),
        }));
        let metrics = maintenance_metrics(None, None, Some(today))?;
        let fleet = &metrics["fleet"];
        let mut last = Map::new();
        for k in [
            "availability_pct",
            "mtbf_days",
            "mttr_days",
            "failures",
            "preventive_pct",
            "pm_compliance_pct",
            "pm_late",
        ] {
            last.insert(k.into(), fleet[k].clone());
        }
        maintenance.insert("last_12_months".into(), Value::Object(last));
        out.insert("maintenance".into(), Value::Object(maintenance));
    }

    match visible("procurements")? {
        None => {
            out.insert("procurement".into(), Value::Null);
        }
        Some(prs) => {
            let pos = visible("purchase_orders")?;
            let all_pos = pos.clone().unwrap_or_default();
            let stages: Vec<Record> = prs
                .iter()
                .map(|p| procurement_status(p, &all_pos))
                .collect();
            let mut by_stage = Map::new();
            for st in &stages {
                count_into(&mut by_stage, &s(st, "stage"));
            }
            let stage_count = |name: &str| by_stage.get(name).and_then(Value::as_i64).unwrap_or(0);
            let year_pos: Vec<&Record> = all_pos
                .iter()
                .filter(|p| {
                    is_in(p, "status", &["issued", "closed"]) && text(p, "date").starts_with(&year)
                })
                .collect();
            let spend = pos.as_ref().map(|_| {
                fl(sum_money(
                    year_pos.iter().map(|p| num(p, "total")).collect(),
                ))
            });
            let unpaid = pos.as_ref().map(|_| {
                fl(sum_money(
                    all_pos
                        .iter()
                        .filter(|p| {
                            truthy(p, "invoice_amount")
                                && !truthy(p, "paid_date")
                                && !is(p, "status", "cancelled")
                        })
                        .map(|p| num(p, "invoice_amount"))
                        .collect(),
                ))
            });
            let mut procurement = json_map(json!({
                "by_stage": by_stage.clone(),
                "in_progress": stages.iter().filter(|st| !is_in(st, "stage", &["paid", "cancelled"])).count(),
                "waiting_approval": stage_count("approval"),
                "approval_value": sum_money(stages.iter().filter(|st| is(st, "stage", "approval"))
                    .map(|st| num(st, "approved_amount")).collect()),
                "spend_year": spend.unwrap_or(Value::Null),
                "unpaid_invoices": unpaid.unwrap_or(Value::Null),
            }));
            let board: Vec<Record> = vendor_board(Some(today))?
                .into_iter()
                .filter(|v| truthy(v, "active"))
                .collect();
            let mut vendors = Map::new();
            vendors.insert("active".into(), json!(board.len()));
            for st in ["approved", "conditional", "blocked", "not_evaluated"] {
                vendors.insert(
                    st.into(),
                    json!(board.iter().filter(|v| is(v, "status", st)).count()),
                );
            }
            vendors.insert(
                "reevaluation_due".into(),
                json!(board
                    .iter()
                    .filter(|v| truthy(v, "reevaluation_overdue"))
                    .count()),
            );
            procurement.insert("vendors".into(), Value::Object(vendors));
            out.insert("procurement".into(), Value::Object(procurement));
        }
    }

    match visible("fixed_assets")? {
        None => {
            out.insert("assets".into(), Value::Null);
        }
        Some(assets) => {
            let held: Vec<(&Record, AssetFigures)> = assets
                .iter()
                .map(|a| (a, asset_figures(a, Some(today))))
                .filter(|(_, f)| !f.disposed)
                .collect();
            let mut by_cat: Vec<(String, i64, f64, f64)> = Vec::new();
            for (a, f) in &held {
                let cat = {
                    let c = text(a, "category");
                    if c.is_empty() {
                        "other".to_string()
                    } else {
                        c
                    }
                };
                let at = match by_cat.iter().position(|(k, ..)| *k == cat) {
                    Some(i) => i,
                    None => {
                        by_cat.push((cat, 0, 0.0, 0.0));
                        by_cat.len() - 1
                    }
                };
                by_cat[at].1 += 1;
                by_cat[at].2 += num(a, "cost");
                by_cat[at].3 += f.book_value;
            }
            let by_category: Map<String, Value> = by_cat
                .into_iter()
                .map(|(k, count, cost, book)| {
                    (
                        k,
                        json!({"count": count, "cost": money(cost), "book_value": money(book)}),
                    )
                })
                .collect();
            out.insert("assets".into(), json!({
                "count": held.len(),
                "cost": sum_money(held.iter().map(|(a, _)| num(a, "cost")).collect()),
                "accumulated_book": sum_money(held.iter().map(|(_, f)| f.accumulated_book).collect()),
                "book_value": sum_money(held.iter().map(|(_, f)| f.book_value).collect()),
                "tax_value": sum_money(held.iter().map(|(_, f)| f.tax_value).collect()),
                "depreciation_year_book": sum_money(held.iter().map(|(_, f)| f.dep_year_book).collect()),
                "fully_depreciated": held.iter().filter(|(_, f)| f.status == "fully_depreciated").count(),
                "impairment_indicated": held.iter().filter(|(a, _)| truthy(a, "impairment_indicators")).count(),
                "by_category": by_category,
            }));
        }
    }

    match visible("performance_cards")? {
        None => {
            out.insert("performance".into(), Value::Null);
        }
        Some(cards) => {
            let mut by_state = Map::new();
            let mut by_rating = Map::new();
            for c in &cards {
                let st = {
                    let t = text(c, "wf_status");
                    if t.is_empty() {
                        "draft".to_string()
                    } else {
                        t
                    }
                };
                count_into(&mut by_state, &st);
                if truthy(c, "rating") {
                    count_into(&mut by_rating, &py::str_of(&val(c, "rating")));
                }
            }
            let scored: Vec<f64> = cards
                .iter()
                .filter(|c| get(c, "final_score").is_some())
                .map(|c| num(c, "final_score"))
                .collect();
            let approved: Vec<f64> = cards
                .iter()
                .filter(|c| get(c, "final_score").is_some() && is(c, "wf_status", "approved"))
                .map(|c| num(c, "final_score"))
                .collect();
            let average = |xs: &[f64]| {
                if xs.is_empty() {
                    Value::Null
                } else {
                    fl(round(py_sum(xs) / xs.len() as f64, 1))
                }
            };
            out.insert(
                "performance".into(),
                json!({
                    "cards": cards.len(), "by_state": by_state, "by_rating": by_rating,
                    "average_score": average(&scored),
                    "average_score_approved": average(&approved),
                }),
            );
        }
    }

    let laboratory = match visible("lab_tests")? {
        None => Value::Null,
        Some(tests) => Value::Object(erp_lab::lab_overview(
            &tests,
            &visible("nonconformities")?.unwrap_or_default(),
            &visible("sample_receipts")?.unwrap_or_default(),
            today,
        )),
    };
    out.insert("laboratory".into(), laboratory);
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    //! Ports of the direct-call tests of `backend/tests/test_erp_ops.py` (expected values worked
    //! out by hand there).

    use super::*;

    fn ymd(y: i32, m: u32, dd: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, dd).expect("date")
    }

    fn rec(value: Value) -> Record {
        json_map(value)
    }

    const TODAY: (i32, u32, u32) = (2026, 10, 26);

    fn today_() -> NaiveDate {
        ymd(TODAY.0, TODAY.1, TODAY.2)
    }

    #[test]
    fn add_months_clamps_to_month_end() {
        assert_eq!(add_months(ymd(2026, 1, 31), 1).ok(), Some(ymd(2026, 2, 28)));
        assert_eq!(add_months(ymd(2025, 9, 1), 12).ok(), Some(ymd(2026, 9, 1)));
        assert_eq!(
            add_months(ymd(2026, 11, 15), 3).ok(),
            Some(ymd(2027, 2, 15))
        );
        assert_eq!(
            add_months(ymd(2024, 3, 31), -1).ok(),
            Some(ymd(2024, 2, 29))
        );
        assert_eq!(
            add_months(ymd(9999, 12, 1), 1).err().map(|e| e.to_string()),
            Some("year 10000 is out of range".into())
        );
    }

    #[test]
    fn dates_parse_like_python() {
        assert_eq!(parse_date("2026-10-01"), Some(ymd(2026, 10, 1)));
        assert_eq!(parse_date("20261001"), Some(ymd(2026, 10, 1)));
        assert_eq!(parse_date("2026010199"), Some(ymd(2026, 1, 1)));
        assert_eq!(parse_date("2026-W40-3"), Some(ymd(2026, 9, 30)));
        assert_eq!(parse_date("2020-W53"), Some(ymd(2020, 12, 28)));
        for bad in [
            "2021-W53",
            "2026-W403",
            "0000-01-01",
            "2026-02-30",
            "2026-1001",
            "",
        ] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
        assert_eq!(
            d(Some(&json!("2026-10-01T08:00:00"))),
            Some(ymd(2026, 10, 1))
        );
        assert_eq!(d(Some(&json!(20261001))), Some(ymd(2026, 10, 1)));
    }

    #[test]
    fn money_rounds_half_to_even_without_negative_zero() {
        assert_eq!(money(2.5), 2.0);
        assert_eq!(money(3.5), 4.0);
        assert!(money(-0.4).is_sign_positive());
        assert_eq!(money(104_166_666.67), 104_166_667.0);
    }

    #[test]
    fn tax_straight_line_group2_full_month_convention() {
        // Rp 400 jt, group 2 (8 years, 12.5%), acquired 15 Oct 2024: 4,166,666.67 per month.
        let start = ymd(2024, 10, 15);
        let rows = depreciation_rows(
            400_000_000.0,
            start,
            Life::Years(8),
            "straight_line",
            12.5,
            0.0,
            None,
        );
        assert_eq!(
            rows.iter().map(|r| r.year).collect::<Vec<_>>(),
            (2024..2033).collect::<Vec<_>>()
        );
        assert_eq!((rows[0].months, rows[0].dep), (3, 12_500_000.0));
        assert!(rows[1..8].iter().all(|r| r.dep == 50_000_000.0));
        let last = rows.last().expect("rows");
        assert_eq!(
            (last.months, last.dep, last.closing),
            (9, 37_500_000.0, 0.0)
        );
        // As of 26 Oct 2026: 25 months x 4,166,666.67 = 104,166,667.
        assert_eq!(accumulated_at(&rows, start, today_()), 104_166_667.0);
        assert_eq!(accumulated_at(&rows, start, ymd(2024, 9, 30)), 0.0);
    }

    #[test]
    fn tax_declining_balance_group1_writes_off_rest_at_end_of_life() {
        let rows = depreciation_rows(
            100_000_000.0,
            ymd(2025, 7, 1),
            Life::Years(4),
            "declining",
            50.0,
            0.0,
            None,
        );
        let got: Vec<(i32, i64, f64)> = rows.iter().map(|r| (r.year, r.months, r.dep)).collect();
        assert_eq!(
            got,
            vec![
                (2025, 6, 25_000_000.0),
                (2026, 12, 37_500_000.0),
                (2027, 12, 18_750_000.0),
                (2028, 12, 9_375_000.0),
                (2029, 6, 9_375_000.0)
            ]
        );
        assert_eq!(rows.last().map(|r| r.closing), Some(0.0));
    }

    #[test]
    fn book_double_declining_stops_at_residual() {
        let rows = depreciation_rows(
            400_000_000.0,
            ymd(2025, 1, 1),
            Life::Years(5),
            "declining",
            40.0,
            40_000_000.0,
            None,
        );
        let deps: Vec<f64> = rows.iter().map(|r| r.dep).collect();
        assert_eq!(
            deps,
            vec![
                160_000_000.0,
                96_000_000.0,
                57_600_000.0,
                34_560_000.0,
                11_840_000.0
            ]
        );
        assert_eq!(rows.last().map(|r| r.closing), Some(40_000_000.0));
    }

    #[test]
    fn fixed_asset_disposal_gain() {
        // Rp 400 jt, group 2, acquired 15 Oct 2024, sold 10 Mar 2026 for Rp 350 jt: 18 months = 75 jt.
        let asset = rec(
            json!({"code": "FA-001", "acquisition_date": "2024-10-15", "cost": 400_000_000,
            "tax_group": "g2", "tax_method": "straight_line", "book_method": "same_as_tax",
            "disposal_date": "2026-03-10", "disposal_type": "sale", "disposal_proceeds": 350_000_000}),
        );
        let fig = asset_figures(&asset, Some(today_()));
        assert_eq!(
            (fig.status, iso(fig.as_of)),
            ("disposed", "2026-03-10".to_string())
        );
        assert_eq!(
            (fig.accumulated_tax, fig.tax_value, fig.book_value),
            (75_000_000.0, 325_000_000.0, 325_000_000.0)
        );
        assert_eq!(
            (fig.gain_loss_book, fig.gain_loss_tax),
            (Some(25_000_000.0), Some(25_000_000.0))
        );
        assert_eq!((fig.tax_life, fig.tax_rate), (8, 12.5));
        let schedule = asset_schedule_result(&asset, Some(today_()));
        let book = &schedule["tables"][0]["rows"];
        assert_eq!(book.as_array().map(Vec::len), Some(3));
        assert_eq!(
            (book[0][0].clone(), book[2][3].clone()),
            (json!("2024"), json!(12_500_000.0))
        );
        // Live schedule as of 1 Jan 2025: Oct–Dec 2024 + Jan 2025 = 4 months = 16,666,667.
        let live = asset_schedule_result(&asset, Some(ymd(2025, 1, 1)));
        let values = live["values"].as_array().cloned().unwrap_or_default();
        let value = |label: &str| {
            values
                .iter()
                .find(|v| v["label"] == label)
                .map(|v| v["value"].clone())
        };
        assert_eq!(
            value("Accumulated depreciation (tax)"),
            Some(json!(16_666_667.0))
        );
        assert_eq!(value("Gain / loss on disposal (books)"), None);
        // Land is not depreciated.
        let land = rec(
            json!({"acquisition_date": "2020-05-01", "cost": 900_000_000, "tax_group": "none",
            "tax_method": "straight_line", "book_method": "same_as_tax", "recoverable_amount": 700_000_000}),
        );
        let fig = asset_figures(&land, Some(today_()));
        assert_eq!(
            (fig.status, fig.book_value),
            ("not_depreciated", 900_000_000.0)
        );
        assert_eq!(
            impairment_indicated(&land, fig.book_value, false),
            Some(200_000_000.0)
        );
    }

    #[test]
    fn impairment_indicated_only_when_recoverable_is_lower() {
        let rich = rec(json!({"recoverable_amount": 1_000_000_000}));
        assert_eq!(impairment_indicated(&rich, 900_000_000.0, false), Some(0.0));
        assert_eq!(
            impairment_indicated(&Record::new(), 900_000_000.0, false),
            None
        );
        assert_eq!(impairment_indicated(&rich, 900_000_000.0, true), None);
    }

    #[test]
    fn kpi_achievement_and_rating() {
        let k = |t: f64, a: f64, p: &str, c: f64| kpi_achievement(t, a, p, c).ok();
        assert_eq!(k(10.0, 12.0, "higher", 120.0), Some(120.0));
        assert_eq!(k(20.0, 15.0, "higher", 120.0), Some(75.0));
        assert_eq!(k(4.0, 3.0, "lower", 200.0), Some(125.0));
        assert_eq!(k(4.0, 9.0, "lower", 120.0), Some(0.0));
        assert_eq!(k(0.0, 0.0, "lower", 120.0), Some(100.0));
        assert_eq!(k(0.0, 1.0, "lower", 120.0), Some(0.0));
        assert_eq!(
            kpi_achievement(0.0, 1.0, "higher", 120.0)
                .err()
                .map(|e| e.to_string()),
            Some("A KPI with target 0 must be lower is better".into())
        );
        let ratings: Vec<&str> = [115.0, 114.99, 105.0, 90.0, 89.9, 70.0, 69.9]
            .iter()
            .map(|s| rating_for(*s))
            .collect();
        assert_eq!(
            ratings,
            [
                "outstanding",
                "very_good",
                "very_good",
                "good",
                "needs_improvement",
                "needs_improvement",
                "unsatisfactory"
            ]
        );
    }

    #[test]
    fn performance_card_scores() {
        // KPIs: 120% (cap) x 40 = 48; (2 - 3/4) = 125% -> cap 120% x 30 = 36; 75% x 30 = 22.5 -> 106.5.
        // Behaviour: 100% x 50 + 110% x 50 = 105. Final 106.5 x 0.7 + 105 x 0.3 = 106.05 -> Very good.
        let mut card = rec(
            json!({"employee": "engineer@example.com", "employee_name": "Staf Teknik",
            "period_type": "annual", "period_start": "2026-01-01", "period_end": "2026-12-31", "kpi_share_pct": 70,
            "kpis": [
                {"perspective": "financial", "kpi": "Pendapatan", "target": 10, "weight": 40, "polarity": "higher", "actual": 12},
                {"perspective": "customer", "kpi": "Keluhan", "target": 4, "weight": 30, "polarity": "lower", "actual": 3},
                {"perspective": "internal", "kpi": "Laporan", "target": 20, "weight": 30, "polarity": "higher", "actual": 15}],
            "competencies": [{"competency": "Kerja sama", "weight": 50, "score": "3"}, {"competency": "K3", "weight": 50, "score": "4"}]}),
        );
        compute_performance(&mut card).expect("valid card");
        assert_eq!(card["kpi_weight_total"], json!(100.0));
        assert_eq!(
            (card["kpi_score"].clone(), card["competency_score"].clone()),
            (json!(106.5), json!(105.0))
        );
        assert_eq!(
            (card["final_score"].clone(), card["rating"].clone()),
            (json!(106.05), json!("very_good"))
        );
        assert_eq!(card["title"], json!("Staf Teknik – 2026"));
        assert_eq!(
            card["scorecard"]["tables"][1]["rows"],
            json!([
                ["Financial", 40.0, 48.0],
                ["Customer", 30.0, 36.0],
                ["Internal process", 30.0, 22.5]
            ])
        );
        // Weights must add up to 100%.
        let mut bad = card.clone();
        bad.insert(
            "kpis".into(),
            json!([{"kpi": "x", "target": 1, "weight": 50, "actual": 1}]),
        );
        assert_eq!(
            compute_performance(&mut bad).err().map(|e| e.to_string()),
            Some("KPI weights must add up to 100%".into())
        );
        // Without every actual there is no final score yet.
        let mut plan = card.clone();
        let kpis: Vec<Value> = rows(&card, "kpis")
            .iter()
            .map(|k| {
                let mut k = (*k).clone();
                k.insert("actual".into(), Value::Null);
                Value::Object(k)
            })
            .collect();
        plan.insert("kpis".into(), Value::Array(kpis));
        compute_performance(&mut plan).expect("plan");
        assert_eq!(
            (plan["final_score"].clone(), plan["rating"].clone()),
            (Value::Null, json!(""))
        );
        assert_eq!(
            (plan["kpi_score"].clone(), plan["competency_score"].clone()),
            (Value::Null, json!(105.0))
        );
    }

    #[test]
    fn required_quotes_thresholds() {
        let cfg = Settings::defaults();
        for (value, expected) in [
            (9_999_999.0, 1),
            (10_000_000.0, 2),
            (49_999_999.0, 2),
            (50_000_000.0, 3),
        ] {
            assert_eq!(required_quotes(value, &cfg), expected, "{value}");
        }
    }

    #[test]
    fn vendor_scores_outcomes_and_standing() {
        let cfg = Settings::defaults();
        // 80, 60, 100, 80, 40 -> 75.0 -> approved; 40, 40, 60, 60, 40 -> 47.0 -> blocked.
        let ok = rec(
            json!({"quality": "4", "delivery": "3", "price": "5", "hse": "4", "responsiveness": "2"}),
        );
        let bad = rec(
            json!({"quality": "2", "delivery": "2", "price": "3", "hse": "3", "responsiveness": "2"}),
        );
        assert_eq!(vendor_score(&ok, &cfg), Some(75.0));
        assert_eq!(vendor_outcome(Some(75.0), false, &cfg), "approved");
        assert_eq!(vendor_score(&bad, &cfg), Some(47.0));
        assert_eq!(vendor_outcome(Some(68.0), false, &cfg), "conditional");
        assert_eq!(vendor_outcome(Some(95.0), true, &cfg), "blocked");
        assert_eq!(vendor_score(&rec(json!({"quality": "5"})), &cfg), None);
        let evaluations = vec![
            rec(
                json!({"id": "a", "vendor_id": "v", "date": "2025-09-01", "outcome": "approved", "score_pct": 75.0,
                "next_evaluation": "2026-09-01"}),
            ),
            rec(
                json!({"id": "b", "vendor_id": "v", "date": "2026-10-20", "outcome": "blocked", "score_pct": 47.0,
                "next_evaluation": "2027-10-20"}),
            ),
            rec(json!({"id": "c", "vendor_id": "v", "date": "2026-10-22", "outcome": ""})),
        ];
        let st = vendor_standing("v", &evaluations[..1], today_());
        assert_eq!(
            (st["status"].clone(), st["reevaluation_overdue"].clone()),
            (json!("approved"), json!(true))
        );
        let st = vendor_standing("v", &evaluations, today_());
        assert_eq!(
            (
                st["status"].clone(),
                st["date"].clone(),
                st["score"].clone()
            ),
            (json!("blocked"), json!("2026-10-20"), json!(47.0))
        );
        assert_eq!(st["reevaluation_overdue"], json!(false));
        assert_eq!(
            vendor_standing("w", &evaluations, today_())["status"],
            json!("not_evaluated")
        );
    }

    #[test]
    fn equipment_due_dates_from_card_and_work_orders() {
        let cfg = Settings::defaults();
        let eq = rec(
            json!({"id": "e1", "code": "DR-01", "name": "Mesin bor", "status": "available",
            "calibration_months": 12, "last_calibration": "2025-09-01", "service_days": 90, "service_hours": 250,
            "last_service_date": "2026-08-01", "last_service_hours": 1000, "hour_meter": 1240}),
        );
        let due = equipment_due(&eq, &[], today_(), &cfg).expect("due");
        // Calibration 1 Sep 2025 + 12 months; service 1 Aug + 90 days = 30 Oct, or at 1250 h.
        assert_eq!(due["next_calibration_due"], json!("2026-09-01"));
        assert_eq!(
            (
                due["next_service_due"].clone(),
                due["next_service_hours"].clone()
            ),
            (json!("2026-10-30"), json!(1250.0))
        );
        assert_eq!(
            (
                due["calibration_status"].clone(),
                due["service_status"].clone()
            ),
            (json!("overdue"), json!("due_soon"))
        );
        let board =
            equipment_board_of(std::slice::from_ref(&eq), &[], &[], today_(), &cfg).expect("board");
        let list = maintenance_due_of(&board);
        let items: Vec<(Value, Value)> = list["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| (i["kind"].clone(), i["status"].clone()))
            .collect();
        assert_eq!(
            items,
            vec![
                (json!("calibration"), json!("overdue")),
                (json!("service"), json!("due_soon"))
            ]
        );
        assert_eq!(list["summary"], json!("Overdue = 1; Due soon = 1"));
        // A preventive work order at 1255 h on 20 Oct and a calibration on 1 Oct reset both.
        let orders = vec![
            rec(
                json!({"equipment_id": "e1", "type": "preventive", "status": "completed", "completed_date": "2026-10-20", "hour_meter": 1255}),
            ),
            rec(
                json!({"equipment_id": "e1", "type": "calibration", "status": "completed", "completed_date": "2026-10-01", "calibration_result": "pass"}),
            ),
        ];
        let b = equipment_board_of(&[eq], &[], &orders, today_(), &cfg)
            .expect("board")
            .remove(0);
        assert_eq!(
            (
                b["next_service_due"].clone(),
                b["next_service_hours"].clone(),
                b["hours_now"].clone()
            ),
            (json!("2027-01-18"), json!(1505.0), json!(1255.0))
        );
        assert_eq!(
            (
                b["service_status"].clone(),
                b["calibration_status"].clone(),
                b["next_calibration_due"].clone()
            ),
            (json!("ok"), json!("ok"), json!("2027-10-01"))
        );
    }

    #[test]
    fn equipment_state_follows_active_mobilisations() {
        let rig =
            rec(json!({"id": "r", "code": "DR-02", "status": "available", "location": "Gudang"}));
        let cpt = rec(json!({"id": "c", "code": "SD-01", "status": "broken"}));
        let mobs = vec![rec(
            json!({"id": "m", "number": "MOB-2026-001", "status": "on_site", "to_location": "Site A",
            "actual_mob_date": "2026-10-06", "equipment": [{"equipment_id": "r"}, {"equipment_id": "c"}]}),
        )];
        let st = equipment_state(&rig, &mobs, &[]);
        assert_eq!(
            (
                st["status"].clone(),
                st["manual_status"].clone(),
                st["location"].clone()
            ),
            (json!("mobilised"), json!("available"), json!("Site A"))
        );
        assert_eq!(st["mobilisation"]["number"], json!("MOB-2026-001"));
        let st = equipment_state(&cpt, &mobs, &[]);
        assert_eq!(
            (st["status"].clone(), st["note"].clone()),
            (json!("broken"), json!("Listed on an active mobilisation"))
        );
        let st = equipment_state(&rig, &[], &[]);
        assert_eq!(
            (st["status"].clone(), st["location"].clone()),
            (json!("available"), json!("Gudang"))
        );
    }

    #[test]
    fn maintenance_metrics_by_hand() {
        let eq = rec(
            json!({"id": "e9", "code": "DR-09", "name": "Mesin bor 9", "status": "available",
            "in_service_date": "2026-01-01", "service_days": 90, "calibration_months": 12, "last_calibration": "2025-05-01"}),
        );
        let new = rec(
            json!({"id": "e10", "code": "DR-10", "status": "available", "in_service_date": "2026-07-01"}),
        );
        let wo = |v: Value| rec(v);
        let orders = vec![
            // Repair reported 10 Feb, restored 13 Feb: 3 days.
            wo(
                json!({"equipment_id": "e9", "type": "corrective", "status": "completed", "date": "2026-02-10", "completed_date": "2026-02-13", "downtime": 3.0}),
            ),
            wo(
                json!({"equipment_id": "e9", "type": "corrective", "status": "completed", "date": "2026-04-01", "completed_date": "2026-04-02", "downtime": 0.5}),
            ),
            wo(
                json!({"equipment_id": "e9", "type": "corrective", "status": "open", "date": "2026-06-28"}),
            ),
            // Planned 31 Mar, done 20 Apr: window 18 days -> late.
            wo(
                json!({"equipment_id": "e9", "type": "preventive", "status": "completed", "date": "2026-03-25", "planned_date": "2026-03-31", "completed_date": "2026-04-20", "downtime": 0.0}),
            ),
            // Planned 1 May, done 10 May: window 28 days -> on time.
            wo(
                json!({"equipment_id": "e9", "type": "calibration", "status": "completed", "date": "2026-05-01", "planned_date": "2026-05-01", "completed_date": "2026-05-10", "downtime": 1.0}),
            ),
            wo(
                json!({"equipment_id": "e9", "type": "preventive", "status": "open", "date": "2026-06-20", "planned_date": "2026-06-29"}),
            ),
        ];
        let equipment = vec![eq, new];
        let m = maintenance_metrics_of(
            &equipment,
            &orders,
            Some(ymd(2026, 1, 1)),
            Some(ymd(2026, 6, 30)),
            ymd(2026, 7, 1),
        )
        .expect("metrics");
        let f = &m["fleet"];
        assert_eq!(
            (
                f["equipment"].clone(),
                f["required_days"].clone(),
                f["downtime_days"].clone()
            ),
            (json!(1), json!(181.0), json!(4.5))
        );
        assert_eq!(f["availability_pct"], json!(97.5));
        assert_eq!(
            (f["failures"].clone(), f["mtbf_days"].clone()),
            (json!(3), json!(58.8))
        );
        assert_eq!(
            (f["repairs_completed"].clone(), f["mttr_days"].clone()),
            (json!(2), json!(1.75))
        );
        assert_eq!(f["preventive_pct"], json!(50.0));
        assert_eq!(
            (
                f["pm_on_time"].clone(),
                f["pm_late"].clone(),
                f["pm_compliance_pct"].clone()
            ),
            (json!(1), json!(1), json!(50.0))
        );
        assert_eq!(
            (
                m["equipment"][0]["pm_pending"].clone(),
                m["tables"][0]["rows"][0][0].clone()
            ),
            (json!(1), json!("DR-09"))
        );
        let later = maintenance_metrics_of(
            &equipment,
            &orders,
            Some(ymd(2026, 1, 1)),
            Some(ymd(2026, 6, 30)),
            today_(),
        )
        .expect("metrics");
        assert_eq!(later["fleet"]["pm_compliance_pct"], json!(33.3));
        assert_eq!(
            m["period"],
            json!({"from": "2026-01-01", "to": "2026-06-30"})
        );
        let err = maintenance_metrics_of(
            &equipment,
            &orders,
            Some(ymd(2026, 7, 1)),
            Some(ymd(2026, 6, 30)),
            today_(),
        );
        assert_eq!(
            err.err().map(|e| e.to_string()),
            Some("The period starts after it ends".into())
        );
        // No equipment: Python's sums of nothing are the integer 0.
        let empty = maintenance_metrics_of(&[], &[], None, None, today_()).expect("metrics");
        assert_eq!(
            (
                empty["fleet"]["required_days"].clone(),
                empty["fleet"]["downtime_days"].clone()
            ),
            (json!(0), json!(0))
        );
    }

    #[test]
    fn purchase_order_progress() {
        let po = rec(
            json!({"status": "issued", "items": [{"qty": 10, "unit_price": 1_000_000}, {"qty": 5, "unit_price": 2_000_000}],
            "receipts": [{"line": 1, "qty": 10}, {"line": 2, "qty": 2}, {"line": 2, "qty": 9, "condition": "damaged"}]}),
        );
        assert_eq!(po_lines(&po), (80.0, 1, 2));
        assert_eq!(po_progress(&po), "partly_received");
        let mut paid = po.clone();
        paid.insert("paid_date".into(), json!("2026-10-25"));
        assert_eq!(po_progress(&paid), "paid");
        let pr = rec(json!({"id": "p", "wf_status": "approved", "approved_amount": 22_200_000.0}));
        let mut issued = po.clone();
        issued.insert("procurement_id".into(), json!("p"));
        issued.insert("id".into(), json!("o"));
        issued.insert("total".into(), json!(22_200_000.0));
        let st = procurement_status(&pr, &[issued]);
        assert_eq!(
            (st["stage"].clone(), st["ordered"].clone()),
            (json!("partly_received"), json!(22_200_000.0))
        );
        assert_eq!(procurement_status(&pr, &[])["stage"], json!("approved"));
    }
}
