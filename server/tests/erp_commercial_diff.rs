//! Differential test of the commercial ERP calculations against recorded reference results.
//!
//! `tests/fixtures/erp_commercial_diff.json` holds the inputs of the module's unit tests and
//! seeded random records (as stored, and raw with ints, text, empty and missing values) with the
//! results of the earlier Python server (another file can be named with
//! `ERP_COMMERCIAL_FIXTURES`). This test runs the same inputs through the Rust functions and
//! compares the JSON: text and key order exactly, ints and floats kept apart, floats to 1e-9
//! relative. Where the Python server crashed (a 500) the Rust code must refuse the input with an
//! error.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{json, Map, Value};
use soilboring_server::erp_commercial::{self as calc, GanttError, OverviewData, Rec};
use soilboring_server::error::{AppError, AppResult};

fn obj(v: &Value) -> Rec {
    v.as_object().cloned().unwrap_or_default()
}

fn opt_obj(v: &Value) -> Option<Rec> {
    v.as_object().cloned()
}

fn list(v: &Value) -> Vec<Rec> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_object).cloned().collect())
        .unwrap_or_default()
}

fn rates(v: &Value) -> HashMap<String, Rec> {
    list(v)
        .into_iter()
        .map(|r| (r["id"].as_str().unwrap_or("").to_string(), r))
        .collect()
}

fn float(x: f64) -> Value {
    soilboring_server::calcbase::float(x)
}

fn opt(x: Option<f64>) -> Value {
    soilboring_server::calcbase::opt(x)
}

fn int(x: f64) -> Value {
    calc::int_value(x)
}

fn opt_int(x: Option<f64>) -> Value {
    x.map_or(Value::Null, int)
}

fn difficulty(input: &Value) -> Value {
    let rows = list(&input["rows"]);
    let refs: Vec<&Rec> = rows.iter().collect();
    let settings = opt_obj(&input["settings"]);
    let factors = calc::effective_factors(settings.as_ref());
    let d = calc::difficulty(&refs, &factors, input["zone"].as_str().unwrap_or(""));
    json!({
        "score": opt(d.score), "index": d.index, "scored": d.scored, "total": d.total,
        "lines": d.lines.iter().map(|x| json!({"key": x.key, "factor": x.factor, "weight": float(x.weight),
                                                "score": opt(x.score), "note": x.note})).collect::<Vec<_>>(),
    })
}

fn earned_value(input: &Value) -> Value {
    let f = |k: &str| input[k].as_f64().unwrap_or(f64::NAN);
    let e = calc::earned_value(f("bac"), f("planned"), f("actual"), f("ac"), f("warning"));
    let pct_complete = float(e.pct_complete);
    json!({
        "bac": int(e.bac), "pv": int(e.pv), "ev": int(e.ev), "ac": int(e.ac), "cv": int(e.cv), "sv": int(e.sv),
        "cpi": opt(e.cpi), "spi": opt(e.spi), "eac": opt_int(e.eac), "etc": opt_int(e.etc), "vac": opt_int(e.vac),
        "eac_atypical": int(e.eac_atypical), "eac_composite": opt_int(e.eac_composite), "tcpi": opt(e.tcpi),
        "pct_complete": pct_complete, "pct_spent": opt(e.pct_spent), "checks": e.checks,
    })
}

/// The Rust result of one case: `Ok(value)`, or the error (a CommercialError is `Invalid`).
fn run(name: &str, input: &Value) -> AppResult<Value> {
    let settings = opt_obj(&input["settings"]);
    let s = settings.as_ref();
    let today = input["today"].as_str();
    Ok(match name {
        "difficulty" => difficulty(input),
        "config" => calc::config(s),
        "approval_level" => json!(calc::approval_level(input["value"].as_f64(), s)),
        "pbd_compute" => {
            let mut record = obj(&input["record"]);
            let (project, client) = (opt_obj(&input["project"]), opt_obj(&input["client"]));
            calc::pbd_compute(
                &mut record,
                &rates(&input["rates"]),
                s,
                project.as_ref(),
                client.as_ref(),
            )?;
            Value::Object(record)
        }
        "quotation_from_pbd" => {
            let client = opt_obj(&input["client"]);
            Value::Object(calc::quotation_from_pbd(
                &obj(&input["pbd"]),
                &rates(&input["rates"]),
                client.as_ref(),
                today.unwrap_or(""),
            )?)
        }
        "client_decision_compute" => {
            let mut record = obj(&input["record"]);
            let (pbd, project) = (opt_obj(&input["pbd"]), opt_obj(&input["project"]));
            calc::client_decision_compute(&mut record, pbd.as_ref(), project.as_ref(), s)?;
            Value::Object(record)
        }
        "earned_value" => earned_value(input),
        "work_plan_compute" => {
            let mut record = obj(&input["record"]);
            let pbd = opt_obj(&input["pbd"]);
            calc::work_plan_compute(&mut record, pbd.as_ref(), s)?;
            Value::Object(record)
        }
        "weeks_from_gantt" => {
            let acts = input["activities"].as_array().cloned().unwrap_or_default();
            match calc::weeks_from_gantt(&acts, input["budget"].as_f64()) {
                Ok(rows) => Value::Array(rows),
                Err(GanttError::Commercial(msg)) => return Err(AppError::Invalid(msg)),
                Err(GanttError::Invalid) => json!({"invalid": true}),
            }
        }
        "guarantee_compute" => {
            let mut record = obj(&input["record"]);
            let (contract, client) = (opt_obj(&input["contract"]), opt_obj(&input["client"]));
            calc::guarantee_compute(&mut record, contract.as_ref(), client.as_ref(), s, today)?;
            Value::Object(record)
        }
        "expiry_status" => json!(calc::expiry_status(
            &obj(&input["record"]),
            input["days"].as_i64().unwrap_or(0),
            today
        )),
        "receivables" => Value::Object(calc::receivables(
            &list(&input["invoices"]),
            &list(&input["projects"]),
            &list(&input["clients"]),
            s,
            today,
            input["client_id"].as_str(),
        )?),
        "contract_values" => {
            let out = calc::contract_values(&list(&input["projects"]), &list(&input["contracts"]));
            Value::Object(out.into_iter().map(|(k, v)| (k, float(v))).collect())
        }
        "client_card" => calc::client_card(
            &obj(&input["client"]),
            &list(&input["projects"]),
            &list(&input["contracts"]),
            &list(&input["invoices"]),
            &list(&input["plans"]),
            &list(&input["pbds"]),
            &list(&input["quotes"]),
            &list(&input["decisions"]),
            &list(&input["clients"]),
            s,
            today,
        )?,
        "overview" => {
            let d = &input["data"];
            let data = OverviewData {
                projects: list(&d["projects"]),
                clients: list(&d["clients"]),
                contracts: list(&d["contracts"]),
                invoices: list(&d["invoices"]),
                pbd: list(&d["pbd"]),
                client_decisions: list(&d["client_decisions"]),
                quotes: list(&d["quotes"]),
                work_plans: list(&d["work_plans"]),
                guarantees: list(&d["guarantees"]),
            };
            let labels: Vec<(String, String)> = [
                ("geotechnical", "Geotechnical drilling"),
                ("cpt", "CPT / sondir"),
                ("geophysics", "Geophysics"),
                ("geology", "Geology"),
                ("survey", "Geodesy & mapping"),
                ("laboratory", "Laboratory testing"),
                ("analysis", "Engineering analysis"),
            ]
            .iter()
            .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
            .collect();
            calc::overview(&data, s, &labels, today)?
        }
        other => panic!("unknown function {other}"),
    })
}

fn compare(expected: &Value, actual: &Value, path: &str) -> Result<(), String> {
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            let e_int = e.is_i64() || e.is_u64();
            let a_int = a.is_i64() || a.is_u64();
            if e_int != a_int {
                return Err(format!(
                    "{path}: Python {e} but Rust {a} (int and float differ)"
                ));
            }
            let (x, y) = (
                e.as_f64().unwrap_or(f64::NAN),
                a.as_f64().unwrap_or(f64::NAN),
            );
            if e_int {
                if e != a {
                    return Err(format!("{path}: Python {e} but Rust {a}"));
                }
            } else if x != y && (x - y).abs() > 1e-9 * x.abs().max(y.abs()) {
                return Err(format!("{path}: Python {x:?} but Rust {y:?}"));
            }
            Ok(())
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Err(format!(
                    "{path}: Python has {} items but Rust {}",
                    e.len(),
                    a.len()
                ));
            }
            for (i, (x, y)) in e.iter().zip(a).enumerate() {
                compare(x, y, &format!("{path}[{i}]"))?;
            }
            Ok(())
        }
        (Value::Object(e), Value::Object(a)) => {
            let (ek, ak): (Vec<&String>, Vec<&String>) = (e.keys().collect(), a.keys().collect());
            if ek != ak {
                return Err(format!("{path}: keys Python {ek:?} but Rust {ak:?}"));
            }
            for (k, x) in e {
                compare(x, &a[k], &format!("{path}.{k}"))?;
            }
            Ok(())
        }
        _ if expected == actual => Ok(()),
        _ => Err(format!("{path}: Python {expected} but Rust {actual}")),
    }
}

#[test]
fn rust_matches_python() {
    let path = std::env::var("ERP_COMMERCIAL_FIXTURES").map_or_else(
        |_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/erp_commercial_diff.json")
        },
        PathBuf::from,
    );
    let text = std::fs::read_to_string(&path).expect("fixture");
    let cases: Vec<Map<String, Value>> = serde_json::from_str(&text).expect("fixture JSON");
    let mut failures: Vec<String> = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let name = case["fn"].as_str().unwrap_or("");
        let mut got = run(name, &case["input"]);
        let mut ok = case.get("ok").cloned();
        // A quote dated with an impossible day ("2026-02-30") is valid 30 days from the real
        // today, which was the day the fixture was recorded: that date is not comparable.
        let bad_day = case["input"]["today"]
            .as_str()
            .is_some_and(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err());
        if name == "quotation_from_pbd" && bad_day {
            for v in [ok.as_mut(), got.as_mut().ok()].into_iter().flatten() {
                if let Some(m) = v.as_object_mut() {
                    m.remove("valid_until");
                }
            }
        }
        let outcome = match (ok.as_ref(), case.get("error"), case.get("crash"), &got) {
            (Some(want), _, _, Ok(have)) => compare(want, have, "result"),
            (_, Some(want), _, Err(AppError::Invalid(have))) if want.as_str() == Some(have) => {
                Ok(())
            }
            (_, _, Some(_), Err(_)) => Ok(()),
            (_, _, Some(_), Ok(Value::Object(m))) if m.contains_key("invalid") => Ok(()),
            _ => Err(format!(
                "Python {:?} but Rust {got:?}",
                case.get("ok")
                    .or(case.get("error"))
                    .or(case.get("crash"))
                    .map(|v| v.to_string().chars().take(300).collect::<String>())
            )),
        };
        if let Err(msg) = outcome {
            failures.push(format!("case {i} ({name}): {msg}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
