//! Differential test of the laboratory calculations against the Python implementation.
//!
//! `server/tools/diff_calc_lab.py` runs every lab worksheet example and generated edge inputs
//! through the Python calculations and stores inputs and results in
//! `tests/fixtures/calc_lab_diff.json`. This test runs the same inputs through the Rust port:
//! numbers must agree to 1e-9 relative (integers stay integers), strings, key order and error
//! texts exactly.

use serde_json::{Map, Value};
use soilboring_server::calc::{lab, lab_ext, CalcFn};
use std::collections::HashMap;

fn fixture() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/calc_lab_diff.json"
    );
    let text = std::fs::read_to_string(path).expect("fixture: run server/tools/diff_calc_lab.py");
    serde_json::from_str(&text).expect("fixture is JSON")
}

fn close(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= 1e-9 * a.abs().max(b.abs()) || (a - b).abs() < 1e-12
}

/// First difference between the expected (Python) and the actual (Rust) JSON, if any.
fn diff(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            if e.is_f64() != a.is_f64() {
                return Some(format!("{path}: number kind differs: {e} vs {a}"));
            }
            let (x, y) = (
                e.as_f64().unwrap_or(f64::NAN),
                a.as_f64().unwrap_or(f64::NAN),
            );
            (!close(x, y)).then(|| format!("{path}: {e} vs {a}"))
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Some(format!("{path}: length {} vs {}", e.len(), a.len()));
            }
            e.iter()
                .zip(a)
                .enumerate()
                .find_map(|(i, (x, y))| diff(x, y, &format!("{path}[{i}]")))
        }
        (Value::Object(e), Value::Object(a)) => {
            let ek: Vec<&String> = e.keys().collect();
            let ak: Vec<&String> = a.keys().collect();
            if ek != ak {
                return Some(format!("{path}: keys {ek:?} vs {ak:?}"));
            }
            e.iter()
                .find_map(|(k, v)| diff(v, &a[k], &format!("{path}.{k}")))
        }
        _ => (expected != actual).then(|| format!("{path}: {expected} vs {actual}")),
    }
}

#[test]
fn rust_matches_python_on_every_fixture_case() {
    let fx = fixture();
    let calcs: HashMap<&str, CalcFn> = lab::registry()
        .into_iter()
        .chain(lab_ext::registry())
        .collect();
    let lab_results = fx["lab_results"].as_object().cloned().unwrap_or_default();
    let cases = fx["cases"].as_array().cloned().unwrap_or_default();
    assert!(cases.len() > 1000, "too few cases: {}", cases.len());
    let mut failures: Vec<String> = Vec::new();
    let (mut ok, mut errors, mut crashes) = (0, 0, 0);
    for case in &cases {
        let name = case["name"].as_str().unwrap_or("?");
        let fname = case["fn"].as_str().unwrap_or("");
        let Some(calc) = calcs.get(fname) else {
            failures.push(format!("{name}: no Rust calculation {fname}"));
            continue;
        };
        let data: Map<String, Value> = case["data"].as_object().cloned().unwrap_or_default();
        let got = calc(&data);
        let expect = &case["expect"];
        if let Some(want) = expect.get("ok") {
            ok += 1;
            match got {
                Err(e) => failures.push(format!("{name}: expected a result, got error {e}")),
                Ok(out) => {
                    if let Some(d) = diff(want, &out, "") {
                        failures.push(format!("{name}: {d}"));
                        continue;
                    }
                    let spec = lab_results
                        .get(case["key"].as_str().unwrap_or(""))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut bounded = out.clone();
                    lab::bound_lab(&mut bounded, &spec);
                    if let Some(d) = diff(&case["bounded_lab"], &bounded["lab"], "bounded lab") {
                        failures.push(format!("{name}: {d}"));
                    }
                }
            }
        } else if let Some(msg) = expect.get("error").and_then(Value::as_str) {
            errors += 1;
            match got {
                Ok(_) => failures.push(format!("{name}: expected error {msg:?}, got a result")),
                Err(e) if e.0 != msg => {
                    failures.push(format!("{name}: error {:?} instead of {msg:?}", e.0))
                }
                Err(_) => {}
            }
        } else {
            crashes += 1;
            if got.is_ok() {
                failures.push(format!(
                    "{name}: Python fails with {}; Rust must refuse the input too",
                    expect["crash"]
                ));
            }
        }
    }
    println!(
        "{} cases: {ok} results, {errors} errors, {crashes} Python internal errors; {} failures",
        cases.len(),
        failures.len()
    );
    for f in failures.iter().take(40) {
        println!("FAIL {f}");
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ",
        failures.len(),
        cases.len()
    );
}
