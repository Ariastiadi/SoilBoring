//! Differential test of the operations ERP calculations against the Python implementation.
//!
//! `server/tools/diff_erp_ops.py` runs the Python functions of `erp_ops.py` and `erp_lab.py` on
//! edge inputs and seeded random inputs (depreciation schedules, fixed asset figures and
//! schedules, the equipment board and maintenance due list, maintenance performance metrics,
//! calibration on a date, performance cards, vendor scores, purchase order progress and
//! procurement stages) and writes the inputs with the Python results (or error messages) to
//! `tests/fixtures/erp_ops_diff.json`. This test runs the same inputs through the Rust functions
//! and requires the same JSON: the same keys in the same order, the same strings, integers where
//! Python has integers, and floats equal to 1e-9 relative.

use chrono::NaiveDate;
use serde_json::{json, Map, Value};
use soilboring_server::erp_lab;
use soilboring_server::erp_ops::{self as ops, AssetFigures, DepRow, Life, Settings};
use soilboring_server::error::AppResult;
use soilboring_server::records::Record;

const FIXTURE: &str = include_str!("fixtures/erp_ops_diff.json");
const REL: f64 = 1e-9;

fn obj(v: &Value) -> Record {
    match v {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    }
}

fn records(v: &Value) -> Vec<Record> {
    v.as_array()
        .map(|a| a.iter().map(obj).collect())
        .unwrap_or_default()
}

fn day(v: &Value) -> Option<NaiveDate> {
    v.as_str().and_then(ops::parse_date)
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn life(v: &Value) -> Life {
    match v {
        Value::Number(n) if !n.is_f64() => Life::Years(n.as_i64().unwrap_or(0)),
        other => Life::Float(f(other)),
    }
}

fn rows_json(rows: &[DepRow]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| {
                json!({"year": r.year, "months": r.months, "opening": r.opening, "dep": r.dep,
                    "accumulated": r.accumulated, "closing": r.closing})
            })
            .collect(),
    )
}

fn opt(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |x| json!(x))
}

fn figures_json(fig: &AssetFigures) -> Value {
    json!({
        "as_of": ops::iso(fig.as_of), "tax_life": fig.tax_life, "tax_rate": fig.tax_rate,
        "tax_method": fig.tax_method, "book_life": fig.book_life.value(), "book_rate": fig.book_rate,
        "book_method": fig.book_method, "residual": fig.residual,
        "tax_rows": rows_json(&fig.tax_rows), "book_rows": rows_json(&fig.book_rows),
        "accumulated_tax": fig.accumulated_tax, "tax_value": fig.tax_value,
        "accumulated_book": fig.accumulated_book, "book_value": fig.book_value,
        "dep_year_tax": fig.dep_year_tax, "dep_year_book": fig.dep_year_book,
        "disposed": fig.disposed, "gain_loss_book": opt(fig.gain_loss_book),
        "gain_loss_tax": opt(fig.gain_loss_tax), "status": fig.status,
    })
}

fn list(items: Vec<Record>) -> Value {
    Value::Array(items.into_iter().map(Value::Object).collect())
}

fn call(kind: &str, a: &Record) -> AppResult<Value> {
    let today = || day(&a["today"]).expect("today");
    let settings = || Settings::from_saved(Some(&obj(&a["saved"])));
    Ok(match kind {
        "date" => ops::d(a.get("text")).map_or(Value::Null, |x| json!(ops::iso(x))),
        "add_months" => {
            let d = day(&a["date"]).expect("date");
            json!(ops::iso(ops::add_months(
                d,
                a["months"].as_i64().unwrap_or(0)
            )?))
        }
        "depreciation" => {
            let start = day(&a["start"]).expect("start");
            let rows = ops::depreciation_rows(
                f(&a["cost"]),
                start,
                life(&a["life"]),
                a["method"].as_str().unwrap_or(""),
                f(&a["rate"]),
                f(&a["residual"]),
                day(&a["stop"]),
            );
            let acc: Vec<Value> = a["when"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| json!(ops::accumulated_at(&rows, start, day(w).expect("when"))))
                .collect();
            json!({"rows": rows_json(&rows), "accumulated": acc})
        }
        "asset" => {
            let record = obj(&a["record"]);
            let when = day(&a["as_of"]);
            let fig = ops::asset_figures(&record, when);
            json!({
                "figures": figures_json(&fig),
                "schedule": ops::asset_schedule_result(&record, when),
                "impairment": opt(ops::impairment_indicated(&record, fig.book_value, fig.disposed)),
            })
        }
        "board" => {
            let board = ops::equipment_board_of(
                &records(&a["equipment"]),
                &records(&a["mobilisations"]),
                &records(&a["work_orders"]),
                today(),
                &settings(),
            )?;
            let due = ops::maintenance_due_of(&board);
            json!({"board": list(board), "due": due})
        }
        "metrics" => ops::maintenance_metrics_of(
            &records(&a["equipment"]),
            &records(&a["work_orders"]),
            day(&a["start"]),
            day(&a["end"]),
            today(),
        )?,
        "calibration" => Value::Object(erp_lab::calibration_on(
            &obj(&a["eq"]),
            &records(&a["orders"]),
            day(&a["when"]).expect("when"),
        )?),
        "since" => {
            let exclude = a.get("exclude").filter(|v| !v.is_null());
            let out = erp_lab::tests_since_of(
                &obj(&a["eq"]),
                &records(&a["orders"]),
                day(&a["when"]).expect("when"),
                exclude,
                &records(&a["tests"]),
            )?;
            json!({"since": out.since.map_or(Value::Null, |x| json!(ops::iso(x))), "tests": out.tests})
        }
        "performance" => {
            let mut record = obj(&a["record"]);
            ops::compute_performance(&mut record)?;
            Value::Object(record)
        }
        "vendor_score" => {
            let cfg = settings();
            let score = ops::vendor_score(&obj(&a["scores"]), &cfg);
            let critical = a["critical"].as_bool().unwrap_or(false);
            json!({"score": opt(score), "outcome": ops::vendor_outcome(score, critical, &cfg)})
        }
        "procurement" => {
            let pos = records(&a["pos"]);
            let lines: Vec<Value> = pos
                .iter()
                .map(|p| {
                    let (pct, full, n) = ops::po_lines(p);
                    json!([pct, full, n])
                })
                .collect();
            json!({
                "status": ops::procurement_status(&obj(&a["pr"]), &pos),
                "progress": pos.iter().map(ops::po_progress).collect::<Vec<_>>(),
                "lines": lines,
            })
        }
        "kpi" => json!(ops::kpi_achievement(
            f(&a["target"]),
            f(&a["actual"]),
            a["polarity"].as_str().unwrap_or(""),
            f(&a["cap"]),
        )?),
        other => panic!("unknown case kind {other}"),
    })
}

fn compare(path: &str, got: &Value, want: &Value) -> Result<(), String> {
    match (got, want) {
        (Value::Number(g), Value::Number(w)) => {
            if g.is_f64() != w.is_f64() {
                return Err(format!("{path}: {got} vs {want} (int/float)"));
            }
            if !w.is_f64() {
                return if g.as_i64() == w.as_i64() && g.as_u64() == w.as_u64() {
                    Ok(())
                } else {
                    Err(format!("{path}: {got} vs {want}"))
                };
            }
            let (g, w) = (
                g.as_f64().unwrap_or(f64::NAN),
                w.as_f64().unwrap_or(f64::NAN),
            );
            let close = g == w || (g - w).abs() <= REL * w.abs().max(g.abs());
            let zero_sign = g == 0.0 && w == 0.0 && g.is_sign_negative() != w.is_sign_negative();
            if close && !zero_sign {
                Ok(())
            } else {
                Err(format!("{path}: {g:?} vs {w:?}"))
            }
        }
        (Value::Array(g), Value::Array(w)) => {
            if g.len() != w.len() {
                return Err(format!("{path}: {} items vs {}", g.len(), w.len()));
            }
            for (i, (x, y)) in g.iter().zip(w).enumerate() {
                compare(&format!("{path}[{i}]"), x, y)?;
            }
            Ok(())
        }
        (Value::Object(g), Value::Object(w)) => {
            let gk: Vec<&String> = g.keys().collect();
            let wk: Vec<&String> = w.keys().collect();
            if gk != wk {
                return Err(format!("{path}: keys {gk:?} vs {wk:?}"));
            }
            for (k, y) in w {
                compare(&format!("{path}.{k}"), &g[k], y)?;
            }
            Ok(())
        }
        _ if got == want => Ok(()),
        _ => Err(format!("{path}: {got} vs {want}")),
    }
}

#[test]
fn operations_calculations_match_python() {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE).expect("fixture");
    assert!(cases.len() > 1000, "fixture too small");
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let kind = case["kind"].as_str().unwrap_or("");
        let got = call(kind, &obj(&case["args"]));
        let outcome = match (&got, case.get("ok"), case.get("error")) {
            (Ok(g), Some(w), _) => compare(&format!("#{i} {kind}"), g, w),
            (Err(e), _, Some(w)) if Value::String(e.to_string()) == *w => Ok(()),
            (Err(e), _, _) => Err(format!(
                "#{i} {kind}: error {e}, python {:?}",
                case.get("ok").or(case.get("error"))
            )),
            (Ok(g), None, w) => Err(format!("#{i} {kind}: got {g}, python error {w:?}")),
        };
        if let Err(msg) = outcome {
            failures.push(msg);
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(30)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
