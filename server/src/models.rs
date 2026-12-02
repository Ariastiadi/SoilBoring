//! Request models of the borehole log (port of `models.py`): the checks of `Report` (create) and
//! `ReportUpdate` (edit) with pydantic's error format, the wireline core sizes, and the
//! `datetime.strptime` dates the logs use. `normalize_email` lives in `auth`.
//!
//! [`PydErrors`] collects errors the way pydantic reports them (`type`, `loc`, `msg`, `input`,
//! `ctx`), so the 422 answers and the import messages built from them match the Python server.

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value};

use crate::error::AppError;
use crate::py;
use crate::records::Record;
use crate::validate::JsonBody;

/// Wireline (Q-series) core sizes: (name, hole diameter mm, core diameter mm).
pub const CORE_SIZES: [(&str, f64, f64); 5] = [
    ("AQ", 48.0, 27.0),
    ("BQ", 60.0, 36.5),
    ("NQ", 75.7, 47.6),
    ("HQ", 96.0, 63.5),
    ("PQ", 122.6, 85.0),
];

/// `CORE_SIZES[name]`: (hole diameter, core diameter).
pub fn core_size(name: &str) -> Option<(f64, f64)> {
    CORE_SIZES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, hole, core)| (*hole, *core))
}

/// The fields of `Report`, in model order (the CSV columns without `SubmittedBy`).
pub const REPORT_FIELDS: [&str; 23] = [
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
    "TargetDepth_m",
    "FinalDepth_m",
    "CasingInstalled_mm",
    "GroundwaterDepth_m",
    "GroundwaterEncountered",
    "SoilDescription",
    "USCS_Class",
    "Avg_SPT_N60",
    "Contractor",
    "LoggingGeologist",
    "Remarks",
];

const NUMERIC_FIELDS: [&str; 9] = [
    "Latitude",
    "Longitude",
    "GroundElevation_mRL",
    "BoreholeDiameter_mm",
    "TargetDepth_m",
    "FinalDepth_m",
    "CasingInstalled_mm",
    "GroundwaterDepth_m",
    "Avg_SPT_N60",
];
const DATE_FIELDS: [&str; 2] = ["StartDate", "EndDate"];
const TEXT_LIMITS: [(&str, usize); 10] = [
    ("BoreholeID", 64),
    ("ProjectName", 200),
    ("SiteName", 200),
    ("DrillingMethod", 100),
    ("DrillRig", 100),
    ("USCS_Class", 20),
    ("Contractor", 200),
    ("LoggingGeologist", 200),
    ("SoilDescription", 2000),
    ("Remarks", 4000),
];
/// Fields `Report` requires (`ReportUpdate` refuses null for them).
const REQUIRED_FIELDS: [&str; 7] = [
    "ProjectName",
    "SiteName",
    "StartDate",
    "EndDate",
    "DrillingMethod",
    "FinalDepth_m",
    "Contractor",
];

// --------------------------------------------------------------------------- pydantic errors

/// Validation errors in pydantic's format; `loc` is relative to the model.
#[derive(Debug, Clone, Default)]
pub struct PydErrors {
    pub errors: Vec<Value>,
}

/// One part of an error location (a field name or a list index).
pub fn loc_of(parts: &[&str]) -> Vec<Value> {
    parts.iter().map(|p| json!(p)).collect()
}

impl PydErrors {
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn push(
        &mut self,
        loc: Vec<Value>,
        kind: &str,
        msg: String,
        input: &Value,
        ctx: Option<Value>,
    ) {
        let mut err = Map::new();
        err.insert("type".into(), json!(kind));
        err.insert("loc".into(), Value::Array(loc));
        err.insert("msg".into(), json!(msg));
        err.insert("input".into(), input.clone());
        if let Some(ctx) = ctx {
            err.insert("ctx".into(), ctx);
        }
        self.errors.push(Value::Object(err));
    }

    /// A `ValueError` raised in a validator (`ctx.error` is the exception, `{}` as JSON).
    pub fn value_error(&mut self, loc: Vec<Value>, text: &str, input: &Value) {
        self.push(
            loc,
            "value_error",
            format!("Value error, {text}"),
            input,
            Some(json!({"error": {}})),
        );
    }

    pub fn missing(&mut self, loc: Vec<Value>, whole_input: &Value) {
        self.push(loc, "missing", "Field required".into(), whole_input, None);
    }

    pub fn extend(&mut self, other: PydErrors) {
        self.errors.extend(other.errors);
    }

    /// FastAPI's 422 answer for a body model (`loc` starts with "body").
    pub fn into_http(self) -> AppError {
        let errors = self
            .errors
            .into_iter()
            .map(|mut e| {
                if let Some(Value::Array(loc)) = e.get_mut("loc") {
                    loc.insert(0, json!("body"));
                }
                e
            })
            .collect();
        AppError::http_value(422, Value::Array(errors))
    }

    /// `ags_import._first_error`: the first message, prefixed with its field when the message
    /// does not name it.
    pub fn first_error(&self) -> String {
        let Some(first) = self.errors.first() else {
            return "invalid value".into();
        };
        let msg = first.get("msg").and_then(Value::as_str).unwrap_or("");
        let msg = if msg.is_empty() { "invalid value" } else { msg };
        let text = msg.strip_prefix("Value error, ").unwrap_or(msg);
        let loc: Vec<String> = first
            .get("loc")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter(|x| !x.is_number())
                    .map(py::str_of)
                    .collect()
            })
            .unwrap_or_default();
        match loc.last() {
            Some(last) if !text.contains(last.as_str()) => format!("{last}: {text}"),
            _ => text.to_string(),
        }
    }

    /// `str(ValidationError)` (without the documentation links).
    pub fn summary(&self, model: &str) -> String {
        let n = self.errors.len();
        let mut out = format!(
            "{n} validation error{} for {model}",
            if n == 1 { "" } else { "s" }
        );
        for e in &self.errors {
            let loc: Vec<String> = e
                .get("loc")
                .and_then(Value::as_array)
                .map(|l| l.iter().map(py::str_of).collect())
                .unwrap_or_default();
            out.push('\n');
            out.push_str(&loc.join("."));
            out.push_str("\n  ");
            out.push_str(e.get("msg").and_then(Value::as_str).unwrap_or(""));
            out.push_str(&format!(
                " [type={}, input_value={}, input_type={}]",
                e.get("type").and_then(Value::as_str).unwrap_or(""),
                py::repr_of(e.get("input").unwrap_or(&Value::Null)),
                py_type_name(e.get("input").unwrap_or(&Value::Null)),
            ));
        }
        out
    }
}

fn py_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// The JSON object of a body model (FastAPI's answers for a missing or non-object body).
pub fn body_object(body: JsonBody) -> Result<Map<String, Value>, AppError> {
    match body.0 {
        None => Err(AppError::http_value(
            422,
            json!([{"type": "missing", "loc": ["body"], "msg": "Field required", "input": null}]),
        )),
        Some(Value::Object(obj)) => Ok(obj),
        Some(other) => Err(AppError::http_value(
            422,
            json!([{"type": "model_attributes_type", "loc": ["body"],
                    "msg": "Input should be a valid dictionary or object to extract fields from", "input": other}]),
        )),
    }
}

/// A string field of a model: `Some(text)` when it is a string within the length limits.
pub fn check_str(
    errs: &mut PydErrors,
    loc: Vec<Value>,
    value: &Value,
    min: usize,
    max: usize,
) -> Option<String> {
    let Value::String(s) = value else {
        errs.push(
            loc,
            "string_type",
            "Input should be a valid string".into(),
            value,
            None,
        );
        return None;
    };
    let n = py::len(s);
    let plural = |k: usize| if k == 1 { "" } else { "s" };
    if n < min {
        errs.push(
            loc,
            "string_too_short",
            format!("String should have at least {min} character{}", plural(min)),
            value,
            Some(json!({"min_length": min})),
        );
        return None;
    }
    if n > max {
        errs.push(
            loc,
            "string_too_long",
            format!("String should have at most {max} character{}", plural(max)),
            value,
            Some(json!({"max_length": max})),
        );
        return None;
    }
    Some(s.clone())
}

/// A `Literal[...]` string field.
pub fn check_literal(
    errs: &mut PydErrors,
    loc: Vec<Value>,
    value: &Value,
    choices: &[&str],
) -> Option<String> {
    if let Some(s) = value.as_str().filter(|s| choices.contains(s)) {
        return Some(s.to_string());
    }
    let quoted: Vec<String> = choices.iter().map(|c| format!("'{c}'")).collect();
    let expected = match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => quoted.join(""),
    };
    errs.push(
        loc,
        "literal_error",
        format!("Input should be {expected}"),
        value,
        Some(json!({"expected": expected})),
    );
    None
}

/// A `bool` field (pydantic's lax rules).
pub fn check_bool(errs: &mut PydErrors, loc: Vec<Value>, value: &Value) -> Option<bool> {
    let parsing = |errs: &mut PydErrors| {
        errs.push(
            loc.clone(),
            "bool_parsing",
            "Input should be a valid boolean, unable to interpret input".into(),
            value,
            None,
        );
        None
    };
    match value {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => match n.as_f64() {
            Some(x) if x == 0.0 || x == 1.0 => Some(x == 1.0),
            _ => parsing(errs),
        },
        Value::String(s) => match s.to_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
            "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
            _ => parsing(errs),
        },
        _ => {
            errs.push(
                loc,
                "bool_type",
                "Input should be a valid boolean".into(),
                value,
                None,
            );
            None
        }
    }
}

// --------------------------------------------------------------------------- dates

#[derive(Clone, Copy)]
enum Tok {
    Year,
    Month,
    Day,
    Lit(char),
}

fn tokens(fmt: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('Y') => out.push(Tok::Year),
                Some('m') => out.push(Tok::Month),
                Some('d') => out.push(Tok::Day),
                Some(other) => out.push(Tok::Lit(other)),
                None => out.push(Tok::Lit('%')),
            }
        } else {
            out.push(Tok::Lit(c));
        }
    }
    out
}

fn digit(c: Option<&char>, range: std::ops::RangeInclusive<char>) -> bool {
    c.is_some_and(|c| range.contains(c))
}

/// The alternatives of `_strptime`'s regex for one directive, in regex order: the number of
/// characters each matches at `pos`.
fn alternatives(tok: Tok, s: &[char], pos: usize) -> Vec<usize> {
    let at = |i: usize| s.get(pos + i);
    let mut out = Vec::new();
    match tok {
        Tok::Year => {
            if (0..4).all(|i| digit(at(i), '0'..='9')) {
                out.push(4);
            }
        }
        Tok::Month => {
            // 1[0-2]|0[1-9]|[1-9]
            if at(0) == Some(&'1') && digit(at(1), '0'..='2') {
                out.push(2);
            }
            if at(0) == Some(&'0') && digit(at(1), '1'..='9') {
                out.push(2);
            }
            if digit(at(0), '1'..='9') {
                out.push(1);
            }
        }
        Tok::Day => {
            // 3[01]|[12]\d|0[1-9]|[1-9]| [1-9]
            if at(0) == Some(&'3') && digit(at(1), '0'..='1') {
                out.push(2);
            }
            if digit(at(0), '1'..='2') && digit(at(1), '0'..='9') {
                out.push(2);
            }
            if at(0) == Some(&'0') && digit(at(1), '1'..='9') {
                out.push(2);
            }
            if digit(at(0), '1'..='9') {
                out.push(1);
            }
            if at(0) == Some(&' ') && digit(at(1), '1'..='9') {
                out.push(2);
            }
        }
        Tok::Lit(c) => {
            if at(0) == Some(&c) {
                out.push(1);
            }
        }
    }
    out
}

fn match_from(s: &[char], toks: &[Tok], pos: usize, parts: &mut [u32; 3]) -> bool {
    let Some((&tok, rest)) = toks.split_first() else {
        return pos == s.len();
    };
    for n in alternatives(tok, s, pos) {
        let text: String = s[pos..pos + n].iter().filter(|c| **c != ' ').collect();
        let slot = match tok {
            Tok::Year => Some(0),
            Tok::Month => Some(1),
            Tok::Day => Some(2),
            Tok::Lit(_) => None,
        };
        let saved = *parts;
        if let Some(i) = slot {
            parts[i] = text.parse().unwrap_or(0);
        }
        if match_from(s, rest, pos + n, parts) {
            return true;
        }
        *parts = saved;
    }
    false
}

/// `datetime.strptime(text, fmt).date()` for formats made of `%Y`, `%m`, `%d` and literal
/// characters (ASCII digits only).
pub fn strptime(text: &str, fmt: &str) -> Option<NaiveDate> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts = [1900u32, 1, 1];
    if !match_from(&chars, &tokens(fmt), 0, &mut parts) {
        return None;
    }
    if parts[0] < 1 {
        return None;
    }
    NaiveDate::from_ymd_opt(parts[0] as i32, parts[1], parts[2])
}

/// `date.strftime("%Y-%m-%d")` (the year is not padded, like glibc).
pub fn ymd(date: NaiveDate) -> String {
    format!("{}-{:02}-{:02}", date.year(), date.month(), date.day())
}

// --------------------------------------------------------------------------- Report

/// `_clean`: numbers become text, line breaks are normalised, control characters removed,
/// surrounding whitespace stripped. Lists and objects are left for the type check to refuse.
fn clean(value: &Value) -> Value {
    match value {
        Value::Number(_) => Value::String(py::str_of(value)),
        Value::String(s) => {
            let text = s.replace("\r\n", "\n").replace('\r', "\n");
            let text: String = text.chars().filter(|c| !is_control(*c)).collect();
            Value::String(py::strip(&text).to_string())
        }
        other => other.clone(),
    }
}

/// `[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]` (tab and line breaks are kept).
pub fn is_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')
}

fn text_limit(name: &str) -> Option<usize> {
    TEXT_LIMITS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, l)| *l)
}

/// `_numeric`: the error text, or `None` when the value is fine.
fn numeric_error(name: &str, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let Some(number) = crate::calcbase::parse_py_float(value) else {
        return Some(format!("{name} must be a number"));
    };
    if !number.is_finite() {
        return Some(format!("{name} must be a finite number"));
    }
    if name == "Latitude" && !(-90.0..=90.0).contains(&number) {
        return Some("Latitude must be between -90 and 90".into());
    }
    if name == "Longitude" && !(-180.0..=180.0).contains(&number) {
        return Some("Longitude must be between -180 and 180".into());
    }
    let never_negative = [
        "BoreholeDiameter_mm",
        "CasingInstalled_mm",
        "TargetDepth_m",
        "FinalDepth_m",
        "GroundwaterDepth_m",
        "Avg_SPT_N60",
    ];
    if never_negative.contains(&name) && number < 0.0 {
        return Some(format!("{name} cannot be negative"));
    }
    None
}

/// `_bool_text` (a "before" validator).
fn bool_text(value: &Value) -> Result<Value, &'static str> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::String(s) if s.is_empty() => Ok(Value::Null),
        Value::Bool(b) => Ok(json!(if *b { "True" } else { "False" })),
        other => {
            let text = py::strip(&py::str_of(other)).to_lowercase();
            match text.as_str() {
                "true" | "yes" | "1" => Ok(json!("True")),
                "false" | "no" | "0" => Ok(json!("False")),
                _ => Err("GroundwaterEncountered must be true or false"),
            }
        }
    }
}

/// `_BAD_ID_CHARS`: `[/\\?#%\x00-\x1f\x7f]`.
fn bad_id_char(c: char) -> bool {
    matches!(
        c,
        '/' | '\\' | '?' | '#' | '%' | '\u{0}'..='\u{1f}' | '\u{7f}'
    )
}

/// The after-validators of one field; `Err(text)` is the first `ValueError`.
fn after_validators(name: &str, value: Value) -> Result<Value, String> {
    let text = value.as_str().map(str::to_string);
    if NUMERIC_FIELDS.contains(&name) {
        if let Some(err) = text.as_deref().and_then(|t| numeric_error(name, t)) {
            return Err(err);
        }
    }
    if DATE_FIELDS.contains(&name) {
        if let Some(t) = text.as_deref().filter(|t| !t.is_empty()) {
            if strptime(t, "%Y-%m-%d").is_none() {
                return Err(format!("{name} must use YYYY-MM-DD"));
            }
        }
    }
    if name == "CoreSize" {
        if let Some(t) = text.as_deref().filter(|t| !t.is_empty()) {
            let size = t.to_uppercase();
            if core_size(&size).is_none() {
                return Err("CoreSize must be one of AQ, BQ, NQ, HQ, PQ".into());
            }
            return Ok(json!(size));
        }
    }
    if let Some(limit) = text_limit(name) {
        if text.as_deref().is_some_and(|t| py::len(t) > limit) {
            return Err(format!("{name} must be at most {limit} characters"));
        }
    }
    if name == "BoreholeID" {
        if let Some(t) = text.as_deref() {
            if t.chars().any(bad_id_char) {
                return Err("BoreholeID cannot contain / \\ ? # % or control characters".into());
            }
            if t == "." || t == ".." {
                return Err("BoreholeID cannot be \".\" or \"..\"".into());
            }
        }
    }
    Ok(value)
}

/// Validates a `Report` (`partial = false`, every field in the result) or a `ReportUpdate`
/// (`partial = true`, only the fields sent: `model_dump(exclude_unset=True)`). Unknown keys,
/// `BoreholeID` of an update and `SubmittedBy` are dropped.
pub fn validate_report(data: &Map<String, Value>, partial: bool) -> Result<Record, PydErrors> {
    let cleaned: Map<String, Value> = data.iter().map(|(k, v)| (k.clone(), clean(v))).collect();
    let whole = Value::Object(cleaned.clone());
    let mut errs = PydErrors::default();
    let mut out = Record::new();
    for name in REPORT_FIELDS {
        if partial && name == "BoreholeID" {
            continue;
        }
        let required_create = !partial && (name == "BoreholeID" || REQUIRED_FIELDS.contains(&name));
        let loc = loc_of(&[name]);
        let Some(raw) = cleaned.get(name) else {
            if required_create {
                errs.missing(loc, &whole);
            } else if !partial {
                out.insert(name.into(), Value::Null);
            }
            continue;
        };
        // "before" validators
        let mut value = raw.clone();
        if partial && REQUIRED_FIELDS.contains(&name) && value.is_null() {
            errs.value_error(loc, &format!("{name} cannot be empty"), raw);
            continue;
        }
        if name == "GroundwaterEncountered" {
            match bool_text(&value) {
                Ok(v) => value = v,
                Err(text) => {
                    errs.value_error(loc, text, raw);
                    continue;
                }
            }
        }
        // type and length constraints
        let min = if required_create || (partial && REQUIRED_FIELDS.contains(&name)) {
            1
        } else {
            0
        };
        if !(value.is_null() && !required_create) {
            match check_str(&mut errs, loc.clone(), &value, min, usize::MAX) {
                Some(_) => {}
                None => continue,
            }
        }
        match after_validators(name, value) {
            Ok(v) => {
                out.insert(name.into(), v);
            }
            Err(text) => errs.value_error(loc, &text, raw),
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    let start = out.get("StartDate").and_then(Value::as_str).unwrap_or("");
    let end = out.get("EndDate").and_then(Value::as_str).unwrap_or("");
    if !start.is_empty() && !end.is_empty() {
        if let (Some(s), Some(e)) = (strptime(start, "%Y-%m-%d"), strptime(end, "%Y-%m-%d")) {
            if s > e {
                errs.value_error(Vec::new(), "StartDate must not be after EndDate", &whole);
                return Err(errs);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn sample() -> Value {
        json!({
            "BoreholeID": "BH-001", "ProjectName": "Proyek Jalan Layang", "SiteName": "Zona A",
            "Latitude": "-6.176", "Longitude": "106.865", "StartDate": "2026-03-10", "EndDate": "2026-03-11",
            "DrillingMethod": "Wash Boring + SPT", "FinalDepth_m": "30.0", "TargetDepth_m": "30",
            "GroundwaterEncountered": true, "GroundwaterDepth_m": "2.8", "USCS_Class": "CL",
            "Avg_SPT_N60": "14", "Contractor": "PT GeoBore", "Remarks": "Lapisan lempung, lunak",
        })
    }

    fn with(overrides: Value) -> Map<String, Value> {
        let mut base = obj(sample());
        for (k, v) in obj(overrides) {
            base.insert(k, v);
        }
        base
    }

    #[test]
    fn valid_report_is_dumped_in_model_order() {
        let mut input = with(
            json!({"SubmittedBy": "spoofed@evil.com", "CoreSize": "pq", "FinalDepth_m": 30.0}),
        );
        input.insert("Unknown".into(), json!("1"));
        let out = validate_report(&input, false).unwrap();
        assert_eq!(
            out.keys().collect::<Vec<_>>(),
            REPORT_FIELDS.iter().collect::<Vec<_>>()
        );
        assert_eq!(out["GroundwaterEncountered"], json!("True"));
        assert_eq!(out["CoreSize"], json!("PQ"));
        assert_eq!(out["FinalDepth_m"], json!("30.0"));
        assert_eq!(out["DrillRig"], Value::Null);
    }

    #[test]
    fn invalid_payloads_are_rejected() {
        // test_reports.test_invalid_payloads_are_rejected and test_regressions
        for bad in [
            json!({"Latitude": "95"}),
            json!({"Longitude": "abc"}),
            json!({"FinalDepth_m": "-3"}),
            json!({"StartDate": "10/03/2026"}),
            json!({"StartDate": "2026-04-01", "EndDate": "2026-03-01"}),
            json!({"BoreholeID": "   "}),
            json!({"GroundwaterEncountered": "maybe"}),
            json!({"BoreholeID": "BH/01"}),
            json!({"BoreholeID": "BH%01"}),
            json!({"BoreholeID": "BH?1"}),
            json!({"BoreholeID": "."}),
            json!({"BoreholeID": ".."}),
            json!({"Avg_SPT_N60": "-3"}),
            json!({"CoreSize": "ZQ"}),
        ] {
            assert!(validate_report(&with(bad.clone()), false).is_err(), "{bad}");
        }
    }

    #[test]
    fn error_messages_match_pydantic() {
        let input = obj(
            json!({"BoreholeID": " ", "Latitude": true, "Longitude": [1], "StartDate": "2026-3-1",
            "EndDate": "2026-02-30", "CoreSize": "zq", "GroundwaterEncountered": "maybe", "FinalDepth_m": "nan",
            "Contractor": "x".repeat(201)}),
        );
        let errs = validate_report(&input, false).unwrap_err();
        let summary: Vec<(String, String)> = errs
            .errors
            .iter()
            .map(|e| {
                (
                    py::str_of(&e["loc"]),
                    e["msg"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let expected = [
            ("['BoreholeID']", "String should have at least 1 character"),
            ("['ProjectName']", "Field required"),
            ("['SiteName']", "Field required"),
            ("['Latitude']", "Input should be a valid string"),
            ("['Longitude']", "Input should be a valid string"),
            ("['EndDate']", "Value error, EndDate must use YYYY-MM-DD"),
            ("['DrillingMethod']", "Field required"),
            (
                "['CoreSize']",
                "Value error, CoreSize must be one of AQ, BQ, NQ, HQ, PQ",
            ),
            (
                "['FinalDepth_m']",
                "Value error, FinalDepth_m must be a finite number",
            ),
            (
                "['GroundwaterEncountered']",
                "Value error, GroundwaterEncountered must be true or false",
            ),
            (
                "['Contractor']",
                "Value error, Contractor must be at most 200 characters",
            ),
        ];
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        assert_eq!(summary, expected);
        let errs = validate_report(&obj(json!({"BoreholeID": "a/b"})), false).unwrap_err();
        assert_eq!(
            errs.first_error(),
            "BoreholeID cannot contain / \\ ? # % or control characters"
        );
    }

    #[test]
    fn partial_update() {
        let errs = validate_report(
            &obj(json!({"StartDate": null, "ProjectName": null, "FinalDepth_m": null, "Remarks": null})),
            true,
        )
        .unwrap_err();
        let msgs: Vec<&str> = errs
            .errors
            .iter()
            .map(|e| e["msg"].as_str().unwrap())
            .collect();
        assert_eq!(
            msgs,
            [
                "Value error, ProjectName cannot be empty",
                "Value error, StartDate cannot be empty",
                "Value error, FinalDepth_m cannot be empty"
            ]
        );
        let out = validate_report(
            &obj(json!({"Remarks": "a\u{0}b\u{1b}c\r\nd", "BoreholeID": "HACK", "SubmittedBy": "x", "Latitude": "1_0"})),
            true,
        )
        .unwrap();
        assert_eq!(out, obj(json!({"Latitude": "1_0", "Remarks": "abc\nd"})));
        assert!(validate_report(&obj(json!({"Remarks": ["x"]})), true).is_err());
        assert!(validate_report(&obj(json!({"Remarks": null})), true).is_ok());
        let errs = validate_report(
            &obj(json!({"StartDate": "2026-03-02", "EndDate": "2026-03-01"})),
            true,
        )
        .unwrap_err();
        assert_eq!(errs.first_error(), "StartDate must not be after EndDate");
    }

    #[test]
    fn strptime_like_python() {
        let d = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd);
        assert_eq!(strptime("2026-3-1", "%Y-%m-%d"), d(2026, 3, 1));
        assert_eq!(strptime("2026-01- 5", "%Y-%m-%d"), d(2026, 1, 5));
        assert_eq!(strptime("2026-12-31", "%Y-%m-%d"), d(2026, 12, 31));
        assert_eq!(strptime("5/3/2026", "%d/%m/%Y"), d(2026, 3, 5));
        assert_eq!(strptime("2026/03/04", "%Y/%m/%d"), d(2026, 3, 4));
        for bad in [
            "2026-02-30",
            "10/03/2026",
            "2026-13-01",
            "2026-01-32",
            "0000-01-01",
            "2026-01-01 ",
            "26-01-01",
        ] {
            assert_eq!(strptime(bad, "%Y-%m-%d"), None, "{bad}");
        }
        assert_eq!(
            ymd(NaiveDate::from_ymd_opt(999, 1, 2).unwrap()),
            "999-01-02"
        );
    }

    #[test]
    fn bool_and_literal_checks() {
        let mut errs = PydErrors::default();
        assert_eq!(check_bool(&mut errs, vec![], &json!("Yes")), Some(true));
        assert_eq!(check_bool(&mut errs, vec![], &json!(0)), Some(false));
        assert_eq!(check_bool(&mut errs, vec![], &json!(2)), None);
        assert_eq!(check_bool(&mut errs, vec![], &json!(null)), None);
        assert_eq!(
            check_literal(&mut errs, vec![], &json!("x"), &["skip", "overwrite"]),
            None
        );
        let msgs: Vec<&str> = errs
            .errors
            .iter()
            .map(|e| e["msg"].as_str().unwrap())
            .collect();
        assert_eq!(
            msgs,
            [
                "Input should be a valid boolean, unable to interpret input",
                "Input should be a valid boolean",
                "Input should be 'skip' or 'overwrite'"
            ]
        );
    }
}
