//! Helpers shared by the laboratory calculation tests (ports of the pytest helpers).
#![allow(dead_code)]

use serde_json::{Map, Value};

/// The laboratory worksheet examples (`tests/fixtures/lab_examples.json`).
pub fn examples() -> Map<String, Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/lab_examples.json"
    );
    let text = std::fs::read_to_string(path).expect("lab_examples.json");
    serde_json::from_str(&text).expect("examples are JSON")
}

/// The result field definitions of the lab tests (from the differential fixture).
pub fn lab_results() -> Map<String, Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/calc_lab_diff.json"
    );
    let text = std::fs::read_to_string(path).expect("calc_lab_diff.json");
    let fx: Value = serde_json::from_str(&text).expect("fixture is JSON");
    fx["lab_results"].as_object().cloned().unwrap_or_default()
}

/// `ex(key, **changes)`: a copy of the example with some fields replaced (null removes nothing:
/// it sets the field to None, as in Python).
pub fn ex(key: &str, changes: Value) -> Map<String, Value> {
    let mut data = examples()[key].as_object().cloned().expect("example");
    if let Value::Object(ch) = changes {
        for (k, v) in ch {
            data.insert(k, v);
        }
    }
    data
}

/// Data from a JSON literal.
pub fn data(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("object")
}

/// `val(out, label)`.
pub fn val(out: &Value, label: &str) -> Value {
    out["values"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["label"] == label))
        .map(|v| v["value"].clone())
        .unwrap_or_else(|| panic!("no value {label:?}"))
}

/// `rows_of(out, title)`.
pub fn rows_of(out: &Value, title: &str) -> Vec<Vec<Value>> {
    out["tables"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["title"] == title))
        .and_then(|t| t["rows"].as_array())
        .map(|rows| {
            rows.iter()
                .map(|r| r.as_array().cloned().unwrap_or_default())
                .collect()
        })
        .unwrap_or_else(|| panic!("no table {title:?}"))
}

/// A JSON number as f64.
pub fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// `pytest.approx(expected, abs=tol)` (tol None: pytest's default rel 1e-6, abs 1e-12).
pub fn approx(actual: f64, expected: f64, tol: Option<f64>) -> bool {
    let tol = tol.unwrap_or_else(|| (1e-6 * expected.abs()).max(1e-12));
    (actual - expected).abs() <= tol
}

#[macro_export]
macro_rules! assert_approx {
    ($actual:expr, $expected:expr) => {{
        let (a, e): (f64, f64) = ($actual, $expected);
        assert!(
            lab_common::approx(a, e, None),
            "{} = {a}, expected ≈ {e}",
            stringify!($actual)
        );
    }};
    ($actual:expr, $expected:expr, $tol:expr) => {{
        let (a, e): (f64, f64) = ($actual, $expected);
        assert!(
            lab_common::approx(a, e, Some($tol)),
            "{} = {a}, expected {e} ± {}",
            stringify!($actual),
            $tol
        );
    }};
}

/// The error message of a calculation that must fail.
pub fn err_of(result: Result<Value, soilboring_server::calcbase::CalcError>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.0,
    }
}
