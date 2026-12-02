//! Records of the business modules (clients, projects, quotations, contracts, field work,
//! laboratory, analyses, reports, invoices): one document per record (`rec/<entity>/<id>.json`),
//! validated against [`crate::entities`] (port of `records.py`).
//!
//! Attachments are kept as separate documents (`file-<id>.b64`).

use base64::Engine as _;
use chrono::Local;
use serde_json::{json, Map, Value};

use crate::calcbase::{fmt_g, py_round, Data};
use crate::error::{AppError, AppResult};
use crate::fields::{Entity, F};
use crate::pyjson::{self, Style};
use crate::{calc, docstore, entities, geo, hooks, py, secrets, sheets};

/// One stored record (a JSON object; key order is kept).
pub type Record = Map<String, Value>;

pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Accepted attachment types and the bytes their content starts with.
pub const FILE_TYPES: [(&str, &[u8]); 8] = [
    ("application/pdf", b"%PDF"),
    ("image/jpeg", b"\xff\xd8\xff"),
    ("image/png", b"\x89PNG"),
    ("text/csv", b""),
    ("text/plain", b""),
    ("application/zip", b"PK"),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        b"PK",
    ),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        b"PK",
    ),
];

/// `^[a-f0-9]{16,24}$`: record and file ids.
pub fn is_id(text: &str) -> bool {
    (16..=24).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_email(text: &str) -> bool {
    let mut parts = text.split('@');
    let ok = |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && !p.chars().any(py::is_space));
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::Invalid(message.into())
}

/// The document of a record; ids that are not ids are `NotFound`.
pub fn doc_name(entity: &str, record_id: &str) -> AppResult<String> {
    if !is_id(record_id) {
        return Err(AppError::NotFound);
    }
    Ok(format!("rec/{entity}/{record_id}.json"))
}

/// The lock that covers every change to records of one entity.
pub fn lock_name(entity: &str) -> String {
    format!("rec/{entity}")
}

/// Stores a record document in the Python format.
pub fn write_record(entity: &str, record: &Record) -> AppResult<()> {
    let id = record.get("id").and_then(Value::as_str).unwrap_or("");
    docstore::write_text(
        &doc_name(entity, id)?,
        &pyjson::compact(&Value::Object(record.clone())),
        false,
    )?;
    Ok(())
}

// --------------------------------------------------------------------------- reading

pub fn list_records(entity: &str) -> AppResult<Vec<Record>> {
    let mut out = Vec::new();
    for text in docstore::list_prefix(&format!("rec/{entity}/"))?.values() {
        if let Some(Ok(Value::Object(record))) = text.as_str().map(serde_json::from_str::<Value>) {
            out.push(record);
        }
    }
    Ok(out)
}

/// The name a record is known by in the activity log: its title field, or for a record titled
/// by a link (a vendor evaluation by its vendor) the linked record's title; the ID if neither.
pub fn display_title(entity: &Entity, record: &Record) -> String {
    let id = || record.get("id").map(py::str_of).unwrap_or_default();
    let value = match record.get(&entity.title) {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => return id(),
    };
    let Some(linked_entity) = entity
        .field(&entity.title)
        .filter(|f| f.kind == "ref")
        .and_then(|f| f.ref_entity.as_deref())
        .and_then(entities::get)
    else {
        return value;
    };
    match get_record(&linked_entity.name, &value) {
        Ok(linked) => match linked.get(&linked_entity.title) {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => value,
        },
        Err(_) => value,
    }
}

pub fn get_record(entity: &str, record_id: &str) -> AppResult<Record> {
    let text = docstore::read_text(&doc_name(entity, record_id)?)?.ok_or(AppError::NotFound)?;
    match serde_json::from_str(&text)? {
        Value::Object(record) => Ok(record),
        _ => Err(AppError::Internal(format!(
            "record {entity}/{record_id} is not an object"
        ))),
    }
}

pub fn get_singleton(entity: &str) -> AppResult<Option<Record>> {
    Ok(list_records(entity)?.into_iter().next())
}

// --------------------------------------------------------------------------- validation

/// Whether a referenced record exists: `refs(entity, id)`.
pub type Refs<'a> = &'a dyn Fn(&str, &str) -> AppResult<bool>;

fn finite(value: &Value, f: &F, place: &str) -> AppResult<Value> {
    let not_number = || invalid(format!("{place} must be a number"));
    let number = match value {
        Value::Null => return Ok(Value::Null),
        Value::String(s) if py::strip(s).is_empty() => return Ok(Value::Null),
        Value::Bool(_) => return Err(not_number()),
        Value::String(s) => {
            crate::calcbase::parse_py_float(&s.replace(',', ".")).ok_or_else(not_number)?
        }
        Value::Number(n) => n.as_f64().ok_or_else(not_number)?,
        _ => return Err(not_number()),
    };
    if !number.is_finite() {
        return Err(not_number());
    }
    if let Some(min) = f.min {
        if number < min {
            return Err(invalid(format!("{place} must be at least {}", fmt_g(min))));
        }
    }
    if let Some(max) = f.max {
        if number > max {
            return Err(invalid(format!("{place} must be at most {}", fmt_g(max))));
        }
    }
    let number = if f.kind == "int" {
        number.trunc()
    } else {
        number
    };
    Ok(json!(py_round(number, 6)))
}

fn text(value: &Value, limit: usize, place: &str) -> AppResult<String> {
    let raw = match value {
        Value::Null => return Ok(String::new()),
        Value::String(s) => s.clone(),
        Value::Number(_) | Value::Bool(_) => py::str_of(value),
        _ => return Err(invalid(format!("{place} must be text"))),
    };
    let cleaned = py::strip(&raw.replace('\0', "")).to_string();
    if py::len(&cleaned) > limit {
        return Err(invalid(format!(
            "{place} must be at most {limit} characters"
        )));
    }
    Ok(cleaned)
}

fn none_or_empty(value: &Value) -> bool {
    matches!(value, Value::Null) || matches!(value, Value::String(s) if s.is_empty())
}

/// Validates one value of a field (`_clean_value`). `record` holds the values cleaned so far
/// (select filters and variants read the field they depend on from it).
pub fn clean_value(
    f: &F,
    value: &Value,
    place: &str,
    record: &Record,
    refs: Refs,
) -> AppResult<Value> {
    match f.kind.as_str() {
        "number" | "int" | "money" | "percent" => finite(value, f, place),
        "text" | "longtext" => Ok(json!(text(value, f.maxlen, place)?)),
        "email" => {
            let t = text(value, 254, place)?;
            if !t.is_empty() && !is_email(&t) {
                return Err(invalid(format!(
                    "{place}: enter a valid email address (name@domain)"
                )));
            }
            Ok(json!(t))
        }
        "user" => Ok(json!(text(value, 254, place)?.to_lowercase())),
        "date" => {
            let t = text(value, 10, place)?;
            if !t.is_empty() && !py::is_iso_date(&t) {
                return Err(invalid(format!("{place} is not a valid date")));
            }
            Ok(json!(t))
        }
        "bool" => Ok(json!(py::truthy(value))),
        "select" => {
            let t = text(value, 60, place)?;
            if !t.is_empty() && !f.option_values().contains(&t) {
                return Err(invalid(format!(
                    "{place}: choose one of the listed options"
                )));
            }
            if let (false, Some(filter)) = (t.is_empty(), &f.options_filter) {
                let group = record.get(filter).cloned().unwrap_or(Value::Null);
                let allowed = f
                    .options
                    .iter()
                    .flatten()
                    .filter_map(Value::as_array)
                    .any(|o| {
                        o.first().map(py::str_of).as_deref() == Some(t.as_str())
                            && (o.len() < 3 || o[2] == group)
                    });
                if !allowed {
                    return Err(invalid(format!(
                        "{place}: this option does not belong to the chosen {filter}"
                    )));
                }
            }
            Ok(json!(t))
        }
        "multiselect" => {
            if none_or_empty(value) {
                return Ok(json!([]));
            }
            let Value::Array(items) = value else {
                return Err(invalid(format!("{place}: choose from the list")));
            };
            let allowed = f.option_values();
            let mut out: Vec<String> = Vec::new();
            for item in items {
                let s = py::str_of(item);
                if !allowed.contains(&s) {
                    return Err(invalid(format!(
                        "{place}: choose one of the listed options"
                    )));
                }
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            Ok(json!(out))
        }
        "ref" => {
            let t = text(value, 40, place)?;
            if !t.is_empty() && (!is_id(&t) || !refs(f.ref_entity.as_deref().unwrap_or(""), &t)?) {
                return Err(invalid(format!(
                    "{place}: the chosen record no longer exists"
                )));
            }
            Ok(json!(t))
        }
        "items" => {
            if none_or_empty(value) {
                return Ok(json!([]));
            }
            let Value::Array(items) = value else {
                return Err(invalid(format!("{place} must be a list")));
            };
            if items.len() > f.max_items {
                return Err(invalid(format!("{place}: at most {} rows", f.max_items)));
            }
            let mut rows = Vec::with_capacity(items.len());
            for (i, row) in items.iter().enumerate() {
                let Value::Object(row) = row else {
                    return Err(invalid(format!("{place} row {} is not valid", i + 1)));
                };
                let mut clean = Record::new();
                for sub in f.fields.iter().flatten() {
                    let sub_place = format!("{place} row {}, {}", i + 1, sub.label);
                    let v = clean_value(
                        sub,
                        row.get(&sub.name).unwrap_or(&Value::Null),
                        &sub_place,
                        &clean,
                        refs,
                    )?;
                    if sub.required && py::is_blank(&v) {
                        return Err(invalid(format!("{sub_place} is required")));
                    }
                    clean.insert(sub.name.clone(), v);
                }
                rows.push(Value::Object(clean));
            }
            Ok(Value::Array(rows))
        }
        "files" => {
            if none_or_empty(value) {
                return Ok(json!([]));
            }
            let items = match value {
                Value::Array(items) if items.len() <= 30 => items,
                _ => return Err(invalid(format!("{place}: at most 30 files"))),
            };
            let mut files = Vec::with_capacity(items.len());
            for item in items {
                let file_id = match item {
                    Value::Object(m) => m.get("id").map(py::str_of).unwrap_or_default(),
                    _ => String::new(),
                };
                let meta = file_meta(&file_id)?.ok_or_else(|| {
                    invalid(format!("{place}: a file was not found; upload it again"))
                })?;
                files.push(meta);
            }
            Ok(Value::Array(files))
        }
        "json" => {
            if f.readonly {
                return Ok(Value::Null);
            }
            if none_or_empty(value) {
                return Ok(json!({}));
            }
            let Value::Object(obj) = value else {
                return Err(invalid(format!("{place} is not valid")));
            };
            if let (Some(by), Some(variants)) = (&f.variants_by, &f.variants) {
                let selector = match record.get(by) {
                    Some(v) if py::truthy(v) => py::str_of(v),
                    _ => String::new(),
                };
                let mut clean = Record::new();
                for sub in variants.get(&selector).into_iter().flatten() {
                    let sub_place = format!("{place}, {}", sub.label);
                    let v = clean_value(
                        sub,
                        obj.get(&sub.name).unwrap_or(&Value::Null),
                        &sub_place,
                        &clean,
                        refs,
                    )?;
                    clean.insert(sub.name.clone(), v);
                }
                return Ok(Value::Object(clean));
            }
            if pyjson::dumps(value, Style::DEFAULT).chars().count() > 200_000 {
                return Err(invalid(format!("{place} is too large")));
            }
            Ok(value.clone())
        }
        _ => Err(invalid(format!("{place}: unsupported field"))),
    }
}

/// Validates the input of a record (`clean`): only the entity's own, writable fields are kept.
pub fn clean(entity: &Entity, data: &Record, refs: Refs) -> AppResult<Record> {
    let mut out = Record::new();
    // Fields others depend on (select filters, variants) are cleaned first.
    let mut order: Vec<&F> = entity.fields.iter().collect();
    order.sort_by_key(|f| u8::from(f.options_filter.is_some() || f.variants_by.is_some()));
    for f in order {
        if f.readonly {
            continue;
        }
        let value = data.get(&f.name).unwrap_or(&f.default);
        let value = clean_value(f, value, &f.label, &out, refs)?;
        if f.required && py::is_blank(&value) {
            if f.name == entity.number_field {
                continue;
            }
            return Err(invalid(format!("{} is required", f.label)));
        }
        out.insert(f.name.clone(), value);
    }
    Ok(out)
}

// --------------------------------------------------------------------------- computed fields

/// `x or 0` for a stored number.
fn n0(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

fn num_opt(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// `float(round(value))`.
fn money(value: f64) -> f64 {
    value.round_ties_even()
}

fn rows<'a>(record: &'a Record, key: &str) -> Vec<&'a Record> {
    match record.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

fn totals(record: &mut Record, discount: bool) {
    let mut subtotal: f64 = rows(record, "items")
        .iter()
        .map(|r| n0(r.get("qty")) * n0(r.get("unit_price")))
        .sum();
    if discount {
        subtotal *= 1.0 - n0(record.get("discount_pct")) / 100.0;
    }
    let sub = money(subtotal);
    let tax = money(subtotal * n0(record.get("tax_pct")) / 100.0);
    record.insert("subtotal".into(), json!(sub));
    record.insert("tax".into(), json!(tax));
    record.insert("total".into(), json!(sub + tax));
}

fn round_up(value: f64, step: f64) -> f64 {
    if step > 0.0 {
        (value / step - 1e-9).ceil() * step
    } else {
        value
    }
}

/// Cost per unit (HPJ) from the build-up lines, then the internal and client prices.
fn rate_buildup(record: &mut Record) -> AppResult<()> {
    let lines = rows(record, "buildup");
    if !py::truthy_opt(record.get("buildup")) {
        for key in [
            "cost_unit",
            "suggested_internal",
            "suggested_client",
            "variance_pct",
        ] {
            record.insert(key.into(), Value::Null);
        }
        return Ok(());
    }
    let mut hpj = 0.0;
    for line in &lines {
        let hours = n0(line.get("life_hours"));
        let Some(coef) = num_opt(line.get("coef")) else {
            continue;
        };
        if hours == 0.0 {
            continue;
        }
        let qty = num_opt(line.get("qty")).unwrap_or(1.0);
        let mut cost = n0(line.get("unit_cost")) * qty;
        cost *= 1.0 - n0(line.get("residual_pct")) / 100.0;
        let alloc = num_opt(line.get("allocation_pct")).unwrap_or(100.0);
        cost *= alloc / 100.0;
        hpj += cost / hours * coef;
    }
    let base = hpj
        * (1.0 + n0(record.get("contingency_pct")) / 100.0)
        * (1.0 + n0(record.get("risk_pct")) / 100.0);
    let step = match record.get("rounding") {
        Some(v) if py::truthy(v) => match v {
            Value::Number(n) => n.as_f64().unwrap_or(1000.0),
            other => crate::calcbase::parse_py_float(&py::str_of(other)).ok_or_else(|| {
                AppError::Internal(format!(
                    "could not convert string to float: {}",
                    py::repr_of(other)
                ))
            })?,
        },
        _ => 1000.0,
    };
    let internal = round_up(
        base * (1.0 + n0(record.get("margin_internal_pct")) / 100.0),
        step,
    );
    let client = round_up(
        base * (1.0 + n0(record.get("margin_client_pct")) / 100.0),
        step,
    );
    record.insert("cost_unit".into(), json!(money(hpj)));
    record.insert("suggested_internal".into(), json!(internal));
    record.insert("suggested_client".into(), json!(client));
    let price = n0(record.get("price"));
    let variance = if client != 0.0 {
        json!(py_round((price - client) / client * 100.0, 1))
    } else {
        Value::Null
    };
    record.insert("variance_pct".into(), variance);
    Ok(())
}

/// Quoted prices against the price list: below the minimum is refused, below the internal
/// (tier 1) price is flagged for approval.
fn price_check(record: &mut Record) -> AppResult<()> {
    let rates: Vec<Record> = list_records("rates")?;
    let mut below: Vec<String> = Vec::new();
    let discount = n0(record.get("discount_pct")) / 100.0;
    for row in rows(record, "items") {
        let rate_id = match row.get("rate_id") {
            Some(v) if py::truthy(v) => v.clone(),
            _ => json!(""),
        };
        let Some(rate) = rates.iter().rev().find(|r| r.get("id") == Some(&rate_id)) else {
            continue;
        };
        let net = n0(row.get("unit_price")) * (1.0 - discount);
        let code = rate
            .get("code")
            .map(py::str_of)
            .unwrap_or_else(|| "None".into());
        if py::truthy_opt(rate.get("min_price")) && net < n0(rate.get("min_price")) {
            return Err(invalid(format!(
                "{code}: the price is below the minimum selling price"
            )));
        }
        if py::truthy_opt(rate.get("internal_price")) && net < n0(rate.get("internal_price")) {
            below.push(code);
        }
    }
    let note = if below.is_empty() {
        String::new()
    } else {
        format!(
            "Below the internal price, needs approval: {}",
            below.join(", ")
        )
    };
    record.insert("price_check".into(), json!(note));
    Ok(())
}

fn has_data(data: &Data) -> bool {
    data.values().any(|value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) | Value::Null => false,
        Value::String(s) => !s.is_empty(),
        _ => true,
    })
}

/// Worksheet calculation; an error is kept on the record instead of refusing the save, so a
/// half-filled worksheet can be stored and finished later.
fn run_sheet(record: &mut Record, kind: &str, key: &str, data: &Data, target: &str) {
    let mut out: Option<Value> = None;
    if !data.is_empty() && has_data(data) {
        out = match sheets::calculate(kind, key, data) {
            Ok(v) => v,
            Err(err) => Some(json!({"error": err.0})),
        };
    }
    set_results(record, target, out);
}

/// `record[target] = out or {}` and the summary line.
fn set_results(record: &mut Record, target: &str, out: Option<Value>) {
    let out = out.filter(py::truthy).unwrap_or_else(|| json!({}));
    let summary = match out.get("summary") {
        Some(v) if py::truthy(v) => py::truncate(&py::str_of(v), 300),
        _ => String::new(),
    };
    record.insert(target.into(), out);
    record.insert("summary".into(), json!(summary));
}

fn object_of(value: Option<&Value>) -> Data {
    match value {
        Some(Value::Object(m)) => m.clone(),
        _ => Data::new(),
    }
}

fn str_key(record: &Record, key: &str) -> String {
    match record.get(key) {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => String::new(),
    }
}

fn add_utm(record: &mut Record) {
    let utm = geo::describe(record.get("latitude"), record.get("longitude"));
    record.insert("utm".into(), utm.unwrap_or(Value::Null));
}

/// Computed fields of a record, run on every save inside the entity lock (`compute`).
/// `today` (ISO date) decides overdue invoices; default: the server's local date.
pub fn compute(entity_name: &str, record: &mut Record, today: Option<&str>) -> AppResult<()> {
    let workflow = entities::get(entity_name).is_some_and(|e| e.workflow);
    if workflow && !py::truthy_opt(record.get("wf_status")) {
        record.insert("wf_status".into(), json!("draft"));
        record.entry("wf_history").or_insert_with(|| json!([]));
    }
    for hook in hooks::compute_hooks(entity_name) {
        hook(record)?;
    }
    match entity_name {
        "quotes" => {
            totals(record, true);
            price_check(record)?;
        }
        "rates" => rate_buildup(record)?,
        "invoices" => {
            totals(record, false);
            let subtotal = n0(record.get("subtotal"));
            let pph = money(subtotal * n0(record.get("pph_pct")) / 100.0);
            record.insert("pph".into(), json!(pph));
            let paid: f64 = rows(record, "payments")
                .iter()
                .map(|p| n0(p.get("amount")))
                .sum();
            record.insert("paid".into(), json!(money(paid)));
            // The client pays the total less the withholding tax it keeps (PPh 23).
            let due = n0(record.get("total")) - pph;
            let outstanding = money((due - paid).max(0.0));
            record.insert("outstanding".into(), json!(outstanding));
            let today = today
                .map(str::to_string)
                .unwrap_or_else(|| Local::now().date_naive().format("%Y-%m-%d").to_string());
            let status = record
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let due_date = str_key(record, "due_date");
            let payment_status = if status == "cancelled" {
                record.insert("outstanding".into(), json!(0.0));
                ""
            } else if outstanding <= 0.0 && due > 0.0 {
                "paid"
            } else if paid > 0.0 {
                "partial"
            } else if !due_date.is_empty() && due_date < today && status == "sent" {
                "overdue"
            } else {
                "unpaid"
            };
            record.insert("payment_status".into(), json!(payment_status));
        }
        "field_activities" => {
            let method = str_key(record, "method");
            let data = object_of(record.get("data"));
            run_sheet(record, "field", &method, &data, "results_calc");
            add_utm(record);
        }
        "cpt" => {
            let enough = matches!(record.get("readings"), Some(Value::Array(r)) if r.len() >= 2);
            let out = match (enough, calc::lookup("cpt_calc.interpret")) {
                (true, Some(interpret)) => match interpret(record) {
                    Ok(v) => Some(v),
                    Err(err) => Some(json!({"error": err.0})),
                },
                _ => None,
            };
            set_results(record, "results", out);
            add_utm(record);
        }
        _ => {}
    }
    if entity_name == "lab_tests" {
        let test_type = str_key(record, "test_type");
        let raw = object_of(record.get("raw"));
        run_sheet(record, "lab", &test_type, &raw, "calc");
        let computed = object_of(record.get("calc").and_then(|c| c.get("lab")));
        if !computed.is_empty() {
            let mut merged = object_of(record.get("results"));
            for (k, v) in computed {
                merged.insert(k, v);
            }
            record.insert("results".into(), Value::Object(merged));
        }
        let mut res = match record.get("results") {
            Some(Value::Object(m)) if !m.is_empty() => m.clone(),
            _ => Map::new(),
        };
        let present =
            |res: &Map<String, Value>, k: &str| !matches!(res.get(k), None | Some(Value::Null));
        if test_type == "atterberg"
            && !present(&res, "pi")
            && present(&res, "ll")
            && present(&res, "pl")
        {
            let pi = py_round(n0(res.get("ll")) - n0(res.get("pl")), 2);
            res.insert("pi".into(), json!(pi));
        }
        if test_type == "grain_size"
            && !present(&res, "fines")
            && present(&res, "silt")
            && present(&res, "clay")
        {
            let fines = py_round(n0(res.get("silt")) + n0(res.get("clay")), 2);
            res.insert("fines".into(), json!(fines));
        }
        record.insert("results".into(), Value::Object(res));
    }
    Ok(())
}

// --------------------------------------------------------------------------- writing

fn next_number(entity: &Entity, when: &str) -> AppResult<String> {
    let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
    let year = py::truncate(if when.is_empty() { &today } else { when }, 4);
    let counter_doc = format!("rec-counter/{}-{year}", entity.name);
    docstore::with_lock(&counter_doc, || {
        let stored = docstore::read_text(&counter_doc)?.unwrap_or_else(|| "0".into());
        let stored = py::strip(&stored);
        let mut current: i64 = if stored.is_empty() {
            0
        } else {
            stored
                .parse()
                .map_err(|_| AppError::Internal(format!("invalid counter {counter_doc}")))?
        };
        let taken: std::collections::HashSet<String> = list_records(&entity.name)?
            .iter()
            .map(|r| {
                r.get(&entity.number_field)
                    .map(py::str_of)
                    .unwrap_or_else(|| "None".into())
            })
            .collect();
        let number = loop {
            current += 1;
            let number = format!("{}-{year}-{current:03}", entity.number_prefix);
            if !taken.contains(&number) {
                break number;
            }
        };
        docstore::write_text(&counter_doc, &current.to_string(), false)?;
        Ok(number)
    })
}

/// Whether a record exists (the `refs` check of [`clean`]).
pub fn exists(entity: &str, record_id: &str) -> AppResult<bool> {
    match doc_name(entity, record_id) {
        Ok(doc) => Ok(docstore::read_text(&doc)?.is_some()),
        Err(_) => Ok(false),
    }
}

fn unique_check(entity: &Entity, record: &Record, record_id: Option<&str>) -> AppResult<()> {
    let key = match entity.name.as_str() {
        "clients" => "name",
        "projects" => "code",
        "contracts" | "quotes" | "invoices" => "number",
        "cpt" => "test_id",
        "rates" => "code",
        _ => return Ok(()), // project_reports: number + version, see client_reports
    };
    let Some(value) = record.get(key).filter(|v| py::truthy(v)) else {
        return Ok(());
    };
    let wanted = py::strip(&py::str_of(value)).to_lowercase();
    for other in list_records(&entity.name)? {
        let same_id = match (other.get("id"), record_id) {
            (Some(Value::String(a)), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        };
        if !same_id && py::strip(&str_key(&other, key)).to_lowercase() == wanted {
            let label = entity
                .field(key)
                .map(|f| f.label.clone())
                .unwrap_or_else(|| key.to_string());
            return Err(AppError::Conflict(format!(
                "{label} '{}' is already used",
                py::str_of(value)
            )));
        }
    }
    Ok(())
}

fn file_fields(entity: &Entity) -> Vec<&str> {
    entity
        .fields
        .iter()
        .filter(|f| f.kind == "files")
        .map(|f| f.name.as_str())
        .collect()
}

fn file_ids(record: &Record, field: &str) -> Vec<String> {
    rows(record, field)
        .iter()
        .map(|m| m.get("id").map(py::str_of).unwrap_or_default())
        .collect()
}

/// Validates and stores a record (new when `record_id` is `None`, except for singletons).
/// `expected_updated_at` refuses a save over someone else's newer change.
pub fn save(
    entity_name: &str,
    data: &Record,
    user: &str,
    record_id: Option<&str>,
    expected_updated_at: Option<&Value>,
) -> AppResult<Record> {
    let entity = entities::get(entity_name).ok_or(AppError::NotFound)?;
    let mut cleaned = clean(entity, data, &exists)?;
    let (record, before) = docstore::with_lock(
        &lock_name(entity_name),
        || -> AppResult<(Record, Record)> {
            let mut record_id = record_id.map(str::to_string);
            let mut before = Record::new();
            if entity.singleton && record_id.is_none() {
                if let Some(existing) = get_singleton(entity_name)? {
                    record_id = existing
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
            }
            if let Some(id) = &record_id {
                before = get_record(entity_name, id)?;
                if let Some(expected) = expected_updated_at {
                    if before.get("updated_at") != Some(expected) {
                        let who = str_key(&before, "updated_by");
                        let who = if who.is_empty() {
                            "Someone".to_string()
                        } else {
                            who
                        };
                        return Err(AppError::Conflict(format!(
                            "{who} changed this record in the meantime; reload before saving"
                        )));
                    }
                }
            }
            if !entity.number_field.is_empty() && !py::truthy_opt(cleaned.get(&entity.number_field))
            {
                let number = match before.get(&entity.number_field) {
                    Some(v) if py::truthy(v) => v.clone(),
                    _ => json!(next_number(entity, &str_key(&cleaned, "date"))?),
                };
                cleaned.insert(entity.number_field.clone(), number);
            }
            unique_check(entity, &cleaned, record_id.as_deref())?;
            let mut record = before.clone();
            for (k, v) in &cleaned {
                record.insert(k.clone(), v.clone());
            }
            let id = record_id.clone().unwrap_or_else(|| secrets::token_hex(8));
            record.insert("id".into(), json!(id));
            if before.is_empty() {
                record.insert("created_at".into(), json!(py::utc_now_iso()));
                record.insert("created_by".into(), json!(user));
            }
            record.insert("updated_at".into(), json!(py::utc_now_iso()));
            record.insert("updated_by".into(), json!(user));
            compute(entity_name, &mut record, None)?;
            write_record(entity_name, &record)?;
            Ok((record, before))
        },
    )?;
    // Files removed from the record are deleted.
    let kept: Vec<String> = file_fields(entity)
        .iter()
        .flat_map(|name| file_ids(&record, name))
        .collect();
    for name in file_fields(entity) {
        for id in file_ids(&before, name) {
            if !kept.contains(&id) {
                delete_file(&id)?;
            }
        }
    }
    Ok(record)
}

/// Stores server-computed results (engineering analyses) on a saved record.
pub fn attach_results(entity_name: &str, record_id: &str, results: Value) -> AppResult<Record> {
    docstore::with_lock(&lock_name(entity_name), || {
        let mut record = get_record(entity_name, record_id)?;
        let summary = match results.get("summary") {
            Some(v) if py::truthy(v) => py::truncate(&py::str_of(v), 300),
            _ => String::new(),
        };
        record.insert("results".into(), results);
        record.insert("summary".into(), json!(summary));
        write_record(entity_name, &record)?;
        Ok(record)
    })
}

/// Records of other kinds that point at this one (they block deleting it).
pub fn references_to(entity_name: &str, record_id: &str) -> AppResult<Vec<String>> {
    let mut found = Vec::new();
    let target = json!(record_id);
    for other in entities::all().values() {
        let ref_fields: Vec<&str> = other
            .fields
            .iter()
            .filter(|f| f.kind == "ref" && f.ref_entity.as_deref() == Some(entity_name))
            .map(|f| f.name.as_str())
            .collect();
        let item_refs: Vec<(&str, &str)> = other
            .fields
            .iter()
            .filter(|f| f.kind == "items")
            .flat_map(|f| {
                f.fields
                    .iter()
                    .flatten()
                    .filter(|s| s.kind == "ref" && s.ref_entity.as_deref() == Some(entity_name))
                    .map(move |s| (f.name.as_str(), s.name.as_str()))
            })
            .collect();
        if ref_fields.is_empty() && item_refs.is_empty() {
            continue;
        }
        for record in list_records(&other.name)? {
            let hit = ref_fields
                .iter()
                .any(|name| record.get(*name) == Some(&target))
                || item_refs.iter().any(|(name, sub)| {
                    rows(&record, name)
                        .iter()
                        .any(|row| row.get(*sub) == Some(&target))
                });
            if hit {
                let title = match record.get(&other.title) {
                    Some(v) if py::truthy(v) => py::str_of(v),
                    _ => record
                        .get("id")
                        .map(py::str_of)
                        .unwrap_or_else(|| "None".into()),
                };
                found.push(format!("{} {title}", other.label_one));
            }
        }
    }
    Ok(found)
}

/// Deletes a record unless a lock hook or a reference keeps it.
pub fn remove(entity_name: &str, record_id: &str) -> AppResult<Record> {
    let entity = entities::get(entity_name).ok_or(AppError::NotFound)?;
    let record = docstore::with_lock(&lock_name(entity_name), || {
        let record = get_record(entity_name, record_id)?;
        if let Some(guard) = hooks::lock_hook(entity_name) {
            if let Some(reason) = guard(&record, "", "delete")?.filter(|r| !r.is_empty()) {
                return Err(AppError::Conflict(reason));
            }
        }
        let users = references_to(entity_name, record_id)?;
        if !users.is_empty() {
            let shown: Vec<&str> = users.iter().take(5).map(String::as_str).collect();
            return Err(AppError::Conflict(format!(
                "Still used by: {}",
                shown.join(", ")
            )));
        }
        docstore::delete(&doc_name(entity_name, record_id)?)?;
        Ok(record)
    })?;
    for name in file_fields(entity) {
        for id in file_ids(&record, name) {
            delete_file(&id)?;
        }
    }
    Ok(record)
}

// --------------------------------------------------------------------------- attachments

fn file_doc(file_id: &str) -> AppResult<String> {
    if !is_id(file_id) {
        return Err(AppError::NotFound);
    }
    Ok(format!("file-{file_id}.b64"))
}

fn strict_base64() -> base64::engine::GeneralPurpose {
    base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireCanonical),
    )
}

/// Stores an uploaded attachment; returns its metadata.
pub fn add_file(name: &str, content_type: &str, data_base64: &str, user: &str) -> AppResult<Value> {
    let Some((_, magic)) = FILE_TYPES.iter().find(|(t, _)| *t == content_type) else {
        return Err(invalid(
            "This file type is not accepted (PDF, JPEG, PNG, CSV, TXT, ZIP, XLSX, DOCX)",
        ));
    };
    let raw = strict_base64()
        .decode(data_base64.as_bytes())
        .map_err(|_| invalid("The file could not be read; upload it again"))?;
    if raw.len() > MAX_FILE_BYTES {
        return Err(invalid("A file can be at most 5 MB"));
    }
    if !raw.starts_with(magic) {
        return Err(invalid("The file content does not match its type"));
    }
    let file_id = secrets::token_hex(12);
    let base = py::strip(if name.is_empty() { "file" } else { name }).to_string();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if (c as u32) < 0x20 || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = py::truncate(&cleaned, 120);
    let cleaned = if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    };
    let meta = json!({
        "id": file_id, "name": cleaned, "type": content_type, "size": raw.len(),
        "added_at": py::utc_now_iso(), "added_by": user,
    });
    let payload =
        json!({"meta": meta, "data": base64::engine::general_purpose::STANDARD.encode(&raw)});
    docstore::write_text(
        &file_doc(&file_id)?,
        &pyjson::dumps(&payload, Style::DEFAULT),
        false,
    )?;
    Ok(meta)
}

fn load_file(file_id: &str) -> AppResult<Option<Value>> {
    let Ok(doc) = file_doc(file_id) else {
        return Ok(None);
    };
    match docstore::read_text(&doc)? {
        Some(text) if !text.is_empty() => Ok(Some(serde_json::from_str(&text)?)),
        _ => Ok(None),
    }
}

/// Metadata of a stored attachment.
pub fn file_meta(file_id: &str) -> AppResult<Option<Value>> {
    Ok(load_file(file_id)?.and_then(|p| p.get("meta").cloned()))
}

/// Metadata and content of a stored attachment.
pub fn read_file(file_id: &str) -> AppResult<Option<(Value, Vec<u8>)>> {
    let Some(payload) = load_file(file_id)? else {
        return Ok(None);
    };
    let data = payload.get("data").and_then(Value::as_str).unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| AppError::Internal(format!("stored file {file_id}: {e}")))?;
    Ok(Some((
        payload.get("meta").cloned().unwrap_or(Value::Null),
        bytes,
    )))
}

pub fn delete_file(file_id: &str) -> AppResult<()> {
    if let Ok(doc) = file_doc(file_id) {
        docstore::delete(&doc)?;
    }
    Ok(())
}

// --------------------------------------------------------------------------- permissions

pub fn can_read(entity: &Entity, role: &str) -> bool {
    entity.reads(role)
}

pub fn owns(entity: &Entity, record: &Record, user_email: &str) -> bool {
    let me = user_email.to_lowercase();
    if str_key(record, "created_by").to_lowercase() == me {
        return true;
    }
    !entity.owner_field.is_empty() && str_key(record, &entity.owner_field).to_lowercase() == me
}

/// Roles in `own_read` see only their own records.
pub fn can_see(entity: &Entity, role: &str, record: &Record, user_email: &str) -> bool {
    if !can_read(entity, role) {
        return false;
    }
    !entity.own_read.iter().any(|r| r == role) || owns(entity, record, user_email)
}

/// Why a record cannot be changed now (lock hook, approval flow), or `None`. The reviewer may
/// correct a submitted record and the approver a reviewed one.
pub fn locked_by_workflow(
    entity: &Entity,
    record: Option<&Record>,
    role: &str,
) -> AppResult<Option<String>> {
    if let (Some(guard), Some(record)) = (hooks::lock_hook(&entity.name), record) {
        if let Some(reason) = guard(record, role, "edit")?.filter(|r| !r.is_empty()) {
            return Ok(Some(reason));
        }
    }
    let Some(record) = record.filter(|_| entity.workflow) else {
        return Ok(None);
    };
    let state = wf_state(record);
    Ok(match state.as_str() {
        "draft" | "returned" => None,
        "submitted" if entity.reviews(role) => None,
        "reviewed" if entity.approves(role) => None,
        "approved" => Some("Approved records cannot be changed; an approver can reopen it".into()),
        _ => Some("This record is waiting for review or approval".into()),
    })
}

/// `record.get("wf_status") or "draft"`.
pub fn wf_state(record: &Record) -> String {
    let state = str_key(record, "wf_status");
    if state.is_empty() {
        "draft".into()
    } else {
        state
    }
}

pub fn can_write(entity: &Entity, role: &str, record: Option<&Record>, user_email: &str) -> bool {
    if entity.writes(role) {
        return true;
    }
    if entity.own_write.iter().any(|r| r == role) {
        return record
            .is_none_or(|r| str_key(r, "created_by").to_lowercase() == user_email.to_lowercase());
    }
    false
}

/// Hides private (money) fields from roles outside management and finance.
pub fn for_viewer(entity: &Entity, record: &Record, role: &str) -> Record {
    if ["admin", "manager", "finance"].contains(&role) {
        return record.clone();
    }
    let private: Vec<&str> = entity
        .fields
        .iter()
        .filter(|f| f.private)
        .map(|f| f.name.as_str())
        .collect();
    record
        .iter()
        .filter(|(k, _)| !private.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_refs(_: &str, _: &str) -> AppResult<bool> {
        Ok(true)
    }

    fn rec(v: Value) -> Record {
        match v {
            Value::Object(m) => m,
            _ => Record::new(),
        }
    }

    #[test]
    fn cleaning_matches_python_messages() {
        let projects = entities::get("projects").unwrap();
        let bad = clean(
            projects,
            &rec(json!({"code": "P", "name": "N", "client_id": "", "status": "tender"})),
            &no_refs,
        );
        assert_eq!(bad.unwrap_err().detail_text(), "Client is required");
        let bad = clean(
            projects,
            &rec(
                json!({"code": "P", "name": "N", "client_id": "0123456789abcdef", "status": "zzz"}),
            ),
            &no_refs,
        );
        assert_eq!(
            bad.unwrap_err().detail_text(),
            "Status: choose one of the listed options"
        );
        let bad = clean(
            projects,
            &rec(
                json!({"code": "P", "name": "N", "client_id": "0123456789abcdef", "contract_value": -1}),
            ),
            &no_refs,
        );
        assert_eq!(
            bad.unwrap_err().detail_text(),
            "Contract value (IDR) must be at least 0"
        );
        let ok = clean(
            projects,
            &rec(json!({"code": " P ", "name": "N", "client_id": "0123456789abcdef", "contract_value": "1,5", "zone": "x"})),
            &no_refs,
        )
        .unwrap();
        assert_eq!(ok["code"], json!("P"));
        assert_eq!(ok["contract_value"], json!(1.5));
        assert_eq!(ok["status"], json!("tender"));
        assert!(!ok.contains_key("zone"));
    }

    #[test]
    fn totals_and_invoices() {
        let mut q = rec(
            json!({"items": [{"qty": 30.0, "unit_price": 450000.0}, {"qty": 15.0, "unit_price": 150000.0}],
                              "discount_pct": 10.0, "tax_pct": 11.0}),
        );
        totals(&mut q, true);
        assert_eq!(q["subtotal"], json!(14175000.0));
        assert_eq!(q["tax"], json!(1559250.0));
        let mut inv = rec(
            json!({"items": [{"qty": 1.0, "unit_price": 10000000.0}], "tax_pct": 11.0, "pph_pct": 2.0,
                                "payments": [{"amount": 5000000.0}], "status": "sent", "due_date": "2026-10-20"}),
        );
        compute("invoices", &mut inv, Some("2026-11-01")).unwrap();
        assert_eq!(inv["total"], json!(11100000.0));
        assert_eq!(inv["outstanding"], json!(5900000.0));
        assert_eq!(inv["payment_status"], json!("partial"));
        let mut unpaid = rec(
            json!({"status": "sent", "due_date": "2026-10-20", "items": [{"qty": 1.0, "unit_price": 5.0}]}),
        );
        compute("invoices", &mut unpaid, Some("2026-11-01")).unwrap();
        assert_eq!(unpaid["payment_status"], json!("overdue"));
    }

    #[test]
    fn rate_buildup_prices() {
        let mut r = rec(
            json!({"buildup": [{"qty": 1.0, "unit_cost": 1600000000.0, "life_hours": 46720.0, "residual_pct": 10.0, "coef": 0.667}],
                              "contingency_pct": 5.0, "risk_pct": 3.0, "margin_internal_pct": 30.0, "margin_client_pct": 60.0,
                              "rounding": "1000", "price": 50000.0}),
        );
        rate_buildup(&mut r).unwrap();
        // Python: records._rate_buildup on the same record.
        assert_eq!(r["cost_unit"], json!(20558.0));
        assert_eq!(r["suggested_internal"], json!(29000.0));
        assert_eq!(r["suggested_client"], json!(36000.0));
        assert_eq!(r["variance_pct"], json!(38.9));
    }

    #[test]
    fn ids_and_permissions() {
        assert!(is_id("0123456789abcdef") && !is_id("0123456789ABCDEF") && !is_id("abc"));
        let projects = entities::get("projects").unwrap();
        let record = rec(json!({"contract_value": 5, "name": "x", "created_by": "a@b"}));
        assert!(!for_viewer(projects, &record, "general").contains_key("contract_value"));
        assert!(for_viewer(projects, &record, "finance").contains_key("contract_value"));
        assert!(
            can_write(projects, "manager", None, "x") && !can_write(projects, "general", None, "x")
        );
    }
}
