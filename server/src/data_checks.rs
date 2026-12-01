//! Data checks for administrators and managers: records that look wrong or incomplete, each with
//! a link to the record. Nothing is changed here (port of `data_checks.py`).
//!
//! Rules and their basis:
//!
//! * Borehole IDs must be unique (also enforced when a log is saved); IDs that only differ in
//!   spaces, dashes or zero padding (BH-01, BH 1, bh01) are listed as possible duplicates.
//! * Strata must not overlap and should run without gaps from the ground surface to the final
//!   depth (ASTM D5434 field logging: the log describes the whole depth drilled).
//! * Strata, SPT, samples and core runs cannot be deeper than the hole's final depth.
//! * SPT (ASTM D1586 / SNI 4153:2008): the test stops at 50 blows in one 150 mm increment, at 100
//!   blows in total or with no advance over 10 blows, which is recorded as refusal. N above 100,
//!   or more than 50 blows in one increment, without a recorded refusal does not fit the method.
//!   A change of N by a factor of 3 and at least 20 blows between neighbouring tests in the same
//!   stratum is listed for checking (gravel, a boulder or a recording error); this is a
//!   screening rule, not a standard.
//! * Coordinates and ground elevation are needed for the location plan and the AGS4 LOCA group.
//! * Laboratory tests and sample receipts need a borehole that exists, and a sample reference
//!   that is in that borehole's samples.
//! * Results of finished tests should be authorised soon (ISO/IEC 17025 7.8.1.1); tests done but
//!   unauthorised for more than N days are listed.
//! * A CPT needs at least two readings to be interpreted.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::analytics::{strptime, DateFormat};
use crate::calcbase::{fmt_g, parse_py_float};
use crate::error::{AppError, AppResult};
use crate::records::{self, Record};
use crate::{hooks, py};

pub type Issue = Value;

/// The checks in page order: key, title, severity.
pub const CHECKS: [(&str, &str, &str); 8] = [
    ("duplicate_ids", "Duplicate borehole IDs", "error"),
    ("strata", "Overlapping or missing strata", "warn"),
    ("too_deep", "Depth data deeper than the hole", "error"),
    ("spt", "SPT N outliers", "warn"),
    ("location", "Missing coordinates or elevation", "warn"),
    (
        "orphans",
        "Samples and lab tests without a borehole",
        "error",
    ),
    ("unauthorised", "Lab tests done but not authorised", "warn"),
    ("cpt_readings", "CPT without readings", "warn"),
];

/// m; depths are stored to the centimetre.
pub const TOLERANCE: f64 = 0.01;

/// A number, or `None` for empty, unparsable or NaN values.
fn num(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    let number = match value {
        Value::Number(n) => n.as_f64()?,
        other => parse_py_float(&py::str_of(other).replace(',', "."))?,
    };
    (!number.is_nan()).then_some(number)
}

/// A stored depth (always a number in the depth data).
fn f(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

/// `int(value or 0)`.
fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map_or(0, |x| x.trunc() as i64)),
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::String(s)) => py::strip(s).parse().unwrap_or(0),
        _ => 0,
    }
}

/// `row.get(key, "")`: the stored value, or "" when the key is missing.
fn get_or_empty(row: &Map<String, Value>, key: &str) -> Value {
    row.get(key).cloned().unwrap_or_else(|| json!(""))
}

fn bh(borehole_id: &str) -> Value {
    json!({"kind": "borehole", "id": borehole_id, "label": borehole_id})
}

fn issue(target: Value, text: &str, vars: Value) -> Issue {
    json!({"target": target, "text": text, "vars": vars})
}

/// Sample reference as it appears in AGS4 (ASCII, compared without case): `details.ascii_ref`.
pub fn ascii_ref(value: &str) -> String {
    let ascii: String = value.nfkd().filter(char::is_ascii).collect();
    py::strip(&ascii).to_uppercase()
}

/// BH-01, BH 1 and bh01 give the same key.
pub fn norm_id(value: &str) -> String {
    let lower = value.to_lowercase();
    let mut out = String::new();
    let chars: Vec<char> = lower.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_lowercase() {
            while i < chars.len() && chars[i].is_ascii_lowercase() {
                out.push(chars[i]);
                i += 1;
            }
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let digits: String = chars[start..i].iter().collect();
            let trimmed = digits.trim_start_matches('0');
            out.push_str(if trimmed.is_empty() { "0" } else { trimmed });
        } else {
            i += 1;
        }
    }
    out
}

fn bid_of(row: &Record) -> String {
    match row.get("BoreholeID") {
        None => String::new(),
        Some(v) => py::str_of(v),
    }
}

pub fn duplicate_ids(rows: &[Record]) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut exact: Vec<(String, Vec<String>)> = Vec::new();
    let mut near: Vec<(String, Vec<String>)> = Vec::new();
    fn add(map: &mut Vec<(String, Vec<String>)>, key: String, id: &str) {
        match map.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => ids.push(id.to_string()),
            None => map.push((key, vec![id.to_string()])),
        }
    }
    for r in rows {
        let bid = py::strip(&py::str_or_empty(r.get("BoreholeID"))).to_string();
        if bid.is_empty() {
            continue;
        }
        add(&mut exact, bid.to_lowercase(), &bid);
        add(&mut near, norm_id(&bid), &bid);
    }
    for (_, ids) in &exact {
        if ids.len() > 1 {
            out.push(issue(
                bh(&ids[0]),
                "{id} is used by {n} logs",
                json!({"id": ids[0], "n": ids.len()}),
            ));
        }
    }
    for (_, ids) in &near {
        let mut distinct: Vec<String> = Vec::new();
        for id in ids {
            if !distinct.contains(id) {
                distinct.push(id.clone());
            }
        }
        distinct.sort_by_key(|a| a.to_lowercase());
        let folded: HashSet<String> = distinct.iter().map(|i| i.to_lowercase()).collect();
        if folded.len() > 1 {
            out.push(issue(
                bh(&distinct[0]),
                "{ids} may be the same borehole",
                json!({"ids": distinct.join(", ")}),
            ));
        }
    }
    out
}

fn rows_of<'a>(entry: Option<&'a Value>, key: &str) -> Vec<&'a Value> {
    entry
        .and_then(|d| d.get(key))
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

fn g(value: f64) -> String {
    fmt_g(value)
}

pub fn strata(rows: &[Record], det: &Map<String, Value>) -> Vec<Issue> {
    let mut out = Vec::new();
    for r in rows {
        let bid = bid_of(r);
        let mut layers = rows_of(det.get(&bid), "layers");
        layers.sort_by(|a, b| {
            (f(a.get("top")), f(a.get("base")))
                .partial_cmp(&(f(b.get("top")), f(b.get("base"))))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let (Some(first), Some(last)) = (layers.first(), layers.last()) else {
            continue;
        };
        if f(first.get("top")) > TOLERANCE {
            out.push(issue(
                bh(&bid),
                "{id}: no stratum from 0 to {top} m",
                json!({"id": bid, "top": first.get("top")}),
            ));
        }
        for pair in layers.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (a_top, a_base, b_top, b_base) = (
                f(a.get("top")),
                f(a.get("base")),
                f(b.get("top")),
                f(b.get("base")),
            );
            if b_top < a_base - TOLERANCE {
                out.push(issue(
                    bh(&bid),
                    "{id}: strata {a} and {b} overlap",
                    json!({"id": bid, "a": format!("{}–{} m", g(a_top), g(a_base)),
                           "b": format!("{}–{} m", g(b_top), g(b_base))}),
                ));
            } else if b_top > a_base + TOLERANCE {
                out.push(issue(
                    bh(&bid),
                    "{id}: gap between {a} m and {b} m",
                    json!({"id": bid, "a": g(a_base), "b": g(b_top)}),
                ));
            }
        }
        if let Some(final_depth) = num(r.get("FinalDepth_m")) {
            let base = f(last.get("base"));
            if base < final_depth - 0.5 {
                out.push(issue(
                    bh(&bid),
                    "{id}: strata end at {base} m, the hole at {final} m",
                    json!({"id": bid, "base": g(base), "final": g(final_depth)}),
                ));
            }
        }
    }
    out
}

fn deepest(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.fold(None, |acc, x| match acc {
        Some(m) if m >= x => Some(m),
        _ => Some(x),
    })
}

pub fn too_deep(rows: &[Record], det: &Map<String, Value>) -> Vec<Issue> {
    let mut out = Vec::new();
    for r in rows {
        let bid = bid_of(r);
        let Some(final_depth) = num(r.get("FinalDepth_m")) else {
            continue;
        };
        let d = det.get(&bid);
        let checks = [
            (
                "Strata",
                deepest(rows_of(d, "layers").iter().map(|x| f(x.get("base")))),
            ),
            (
                "SPT",
                deepest(rows_of(d, "spt").iter().map(|x| f(x.get("depth")))),
            ),
            (
                "Samples",
                deepest(rows_of(d, "samples").iter().map(|x| {
                    let base = x.get("base");
                    if py::truthy_opt(base) {
                        f(base)
                    } else {
                        f(x.get("top"))
                    }
                })),
            ),
            (
                "Core runs",
                deepest(rows_of(d, "core").iter().map(|x| f(x.get("base")))),
            ),
        ];
        for (what, depth) in checks {
            if let Some(depth) = depth {
                if depth > final_depth + TOLERANCE {
                    out.push(issue(
                        bh(&bid),
                        "{id}: {what} reach {depth} m, the final depth is {final} m",
                        json!({"id": bid, "what": what, "depth": g(depth), "final": g(final_depth)}),
                    ));
                }
            }
        }
    }
    out
}

pub fn spt(rows: &[Record], det: &Map<String, Value>) -> Vec<Issue> {
    let mut out = Vec::new();
    for r in rows {
        let bid = bid_of(r);
        let d = det.get(&bid);
        let layers = rows_of(d, "layers");
        let mut tests = rows_of(d, "spt");
        tests.sort_by(|a, b| {
            f(a.get("depth"))
                .partial_cmp(&f(b.get("depth")))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let layer_of = |depth: f64| {
            layers
                .iter()
                .position(|x| f(x.get("top")) <= depth && depth < f(x.get("base")))
        };
        for t in &tests {
            let refusal = !py::is_none_or_empty_str(t.get("penetration_mm"))
                && int_of(t.get("penetration_mm")) < 300;
            let n = int_of(t.get("inc1")) + int_of(t.get("inc2"));
            let most = int_of(t.get("seat"))
                .max(int_of(t.get("inc1")))
                .max(int_of(t.get("inc2")));
            if !refusal && (n > 100 || most > 50) {
                out.push(issue(
                    bh(&bid),
                    "{id} at {depth} m: N = {n} without a recorded refusal",
                    json!({"id": bid, "depth": g(f(t.get("depth"))), "n": n}),
                ));
            }
        }
        for pair in tests.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (na, nb) = (a.get("n"), b.get("n"));
            let reported = |x: &Value| {
                x.get("reported")
                    .map_or(String::new(), py::str_of)
                    .contains('/')
            };
            let (Some(na), Some(nb)) = (na.filter(|v| !v.is_null()), nb.filter(|v| !v.is_null()))
            else {
                continue;
            };
            if reported(a) || reported(b) {
                continue;
            }
            let (da, db) = (f(a.get("depth")), f(b.get("depth")));
            let same = layer_of(da).is_some() && layer_of(da) == layer_of(db);
            let (x, y) = (f(Some(na)), f(Some(nb)));
            let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
            if same && hi - lo >= 20.0 && hi >= 3.0 * lo.max(1.0) {
                out.push(issue(
                    bh(&bid),
                    "{id}: N jumps from {a} to {b} between {da} and {db} m in one stratum",
                    json!({"id": bid, "a": x.trunc() as i64, "b": y.trunc() as i64, "da": g(da), "db": g(db)}),
                ));
            }
        }
    }
    out
}

fn cpt_target(c: &Record) -> Value {
    json!({"kind": "cpt", "id": c.get("id"), "label": get_or_empty(c, "test_id")})
}

pub fn location(rows: &[Record], cpt: &[Record]) -> Vec<Issue> {
    let mut out = Vec::new();
    for r in rows {
        let bid = bid_of(r);
        let (lat, lon) = (num(r.get("Latitude")), num(r.get("Longitude")));
        let missing = match (lat, lon) {
            (Some(a), Some(b)) => a == 0.0 && b == 0.0,
            _ => true,
        };
        if missing {
            out.push(issue(bh(&bid), "{id}: no coordinates", json!({"id": bid})));
        }
        if num(r.get("GroundElevation_mRL")).is_none() {
            out.push(issue(
                bh(&bid),
                "{id}: no ground elevation",
                json!({"id": bid}),
            ));
        }
    }
    for c in cpt {
        if num(c.get("latitude")).is_none() || num(c.get("longitude")).is_none() {
            out.push(issue(
                cpt_target(c),
                "CPT {id}: no coordinates",
                json!({"id": get_or_empty(c, "test_id")}),
            ));
        }
    }
    out
}

pub fn orphans(
    rows: &[Record],
    det: &Map<String, Value>,
    lab: &[Record],
    receipts: &[Record],
) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut known: HashMap<String, Value> = HashMap::new();
    for r in rows {
        known.insert(
            py::str_or_empty(r.get("BoreholeID")).to_lowercase(),
            get_or_empty(r, "BoreholeID"),
        );
    }
    let mut refs: HashMap<String, HashSet<String>> = HashMap::new();
    for (bid, d) in det {
        let set = rows_of(Some(d), "samples")
            .iter()
            .map(|s| ascii_ref(&py::str_or_empty(s.get("ref"))))
            .collect();
        refs.insert(bid.to_lowercase(), set);
    }
    for (kind, items, label) in [
        ("lab_test", lab, "Lab test"),
        ("sample_receipt", receipts, "Sample receipt"),
    ] {
        for t in items {
            let bid = py::str_or_empty(t.get("borehole_id"));
            let sample = get_or_empty(t, "sample_ref");
            let target_label = py::strip(&format!("{bid} {}", py::str_of(&sample))).to_string();
            let target = json!({"kind": kind, "id": t.get("id"), "label": target_label});
            let key = bid.to_lowercase();
            if bid.is_empty() || !known.contains_key(&key) {
                let shown = if bid.is_empty() {
                    "–".to_string()
                } else {
                    bid.clone()
                };
                out.push(issue(
                    target,
                    "{what} {sample}: borehole {id} does not exist",
                    json!({"what": label, "sample": sample, "id": shown}),
                ));
            } else if py::truthy_opt(t.get("sample_ref")) {
                if let Some(set) = refs.get(&key).filter(|s| !s.is_empty()) {
                    let wanted = ascii_ref(&py::str_of(&sample));
                    if !set.contains(&wanted) {
                        out.push(issue(
                            target,
                            "{what} {sample}: sample not in the samples of {id}",
                            json!({"what": label, "sample": sample, "id": known[&key]}),
                        ));
                    }
                }
            }
        }
    }
    out
}

pub fn unauthorised(lab: &[Record], days: i64, today: NaiveDate) -> Vec<Issue> {
    let mut out = Vec::new();
    for t in lab {
        if t.get("status").and_then(Value::as_str) != Some("done")
            || py::truthy_opt(t.get("authorised"))
        {
            continue;
        }
        let when = if py::truthy_opt(t.get("tested")) {
            py::str_or_empty(t.get("tested"))
        } else {
            py::truncate(&py::str_or_empty(t.get("updated_at")), 10)
        };
        let Some(date) = strptime(&py::truncate(&when, 10), DateFormat::YmdDash) else {
            continue;
        };
        let since = (today - date).num_days();
        if since > days {
            let label = format!(
                "{} {}",
                py::str_of(&get_or_empty(t, "borehole_id")),
                py::str_of(&get_or_empty(t, "sample_ref"))
            );
            out.push(issue(
                json!({"kind": "lab_test", "id": t.get("id"), "label": label}),
                "{sample}: done {n} days ago, not authorised",
                json!({"sample": label, "n": since}),
            ));
        }
    }
    out
}

pub fn cpt_readings(cpt: &[Record]) -> Vec<Issue> {
    cpt.iter()
        .filter_map(|c| {
            let n = c
                .get("readings")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            (n < 2).then(|| {
                issue(
                    cpt_target(c),
                    "CPT {id}: {n} readings",
                    json!({"id": get_or_empty(c, "test_id"), "n": n}),
                )
            })
        })
        .collect()
}

/// Everything the checks read.
pub struct Inputs {
    pub rows: Vec<Record>,
    pub det: Map<String, Value>,
    pub lab: Vec<Record>,
    pub cpt: Vec<Record>,
    pub receipts: Vec<Record>,
}

/// All checks over the given data.
pub fn run_with(data: &Inputs, days: i64, today: NaiveDate) -> Value {
    let mut checks = Vec::new();
    let mut total = 0usize;
    for (key, title, severity) in CHECKS {
        let items = match key {
            "duplicate_ids" => duplicate_ids(&data.rows),
            "strata" => strata(&data.rows, &data.det),
            "too_deep" => too_deep(&data.rows, &data.det),
            "spt" => spt(&data.rows, &data.det),
            "location" => location(&data.rows, &data.cpt),
            "orphans" => orphans(&data.rows, &data.det, &data.lab, &data.receipts),
            "unauthorised" => unauthorised(&data.lab, days, today),
            _ => cpt_readings(&data.cpt),
        };
        total += items.len();
        let count = items.len();
        let shown: Vec<Value> = items.into_iter().take(500).collect();
        checks.push(json!({"key": key, "title": title, "severity": severity, "count": count, "items": shown}));
    }
    json!({"checks": checks, "days": days, "boreholes": data.rows.len(), "total": total})
}

/// The data checks over the stored logs, depth data and records. `today` is the local date of
/// the app's time zone.
pub fn run(days: i64) -> AppResult<Value> {
    let unavailable = || AppError::http(503, "Borehole logs are not available");
    let rows = hooks::LOAD_REPORTS.ok_or_else(unavailable)?()?;
    // SPT rows keep seat, increments and penetration next to N.
    let det = hooks::ALL_DETAILS.ok_or_else(unavailable)?()?;
    let data = Inputs {
        rows,
        det,
        lab: records::list_records("lab_tests")?,
        cpt: records::list_records("cpt")?,
        receipts: records::list_records("sample_receipts")?,
    };
    Ok(run_with(&data, days, crate::config::local_today()))
}

#[cfg(test)]
#[path = "data_checks_tests.rs"]
mod tests;
