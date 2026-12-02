//! Differential test of the borehole log modules against recorded reference results.
//!
//! `tests/fixtures/ags_diff.json` holds inputs and the results of the earlier Python server for
//! them: AGS4 exports (byte for byte; those files passed the official AGS4 checker), import plans
//! (the JSON text, key order and number formatting included), the request models (validation
//! errors by type, location, message and input) and the reports.csv reader and writer. The
//! fixture is fixed reference data: change it only together with an intended behaviour change.

use std::sync::{Mutex, OnceLock};

use chrono::NaiveDate;
use serde_json::{json, Map, Value};
use soilboring_server::{ags, ags_import, details, docstore, models, pyjson, storage};

fn fixture() -> &'static Value {
    static FIXTURE: OnceLock<Value> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ags_diff.json");
        let text = std::fs::read_to_string(path).expect("fixture tests/fixtures/ags_diff.json");
        serde_json::from_str(&text).expect("fixture is JSON")
    })
}

/// One store for the whole test binary; the tests that use it run one at a time.
fn store() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("soilboring-ags-diff-{}", std::process::id()));
        let settings = docstore::StoreSettings {
            database_url: String::new(),
            data_path: dir,
            on_vercel: false,
            pool_size: 1,
        };
        docstore::init(&settings).expect("store");
    });
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn cases(section: &str) -> &'static Vec<Value> {
    fixture()[section].as_array().expect("section")
}

fn objects(value: &Value) -> Vec<Map<String, Value>> {
    value
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_object().cloned()).collect())
        .unwrap_or_default()
}

#[test]
fn export_is_byte_identical() {
    let today =
        NaiveDate::parse_from_str(fixture()["today"].as_str().unwrap(), "%Y-%m-%d").unwrap();
    let mut failures = Vec::new();
    for case in cases("export") {
        let name = case["name"].as_str().unwrap();
        let reports = objects(&case["reports"]);
        let depth = case["depth"].as_object();
        let got = ags::build_ags(
            case["project"].as_str().unwrap(),
            &reports,
            Some(today),
            depth,
        );
        let expected = &case["expected"];
        match got {
            Ok((filename, text)) => {
                if expected.get("filename") != Some(&json!(filename))
                    || expected.get("text") != Some(&json!(text))
                {
                    let want = expected.get("text").and_then(Value::as_str).unwrap_or("");
                    let line = want
                        .split("\r\n")
                        .zip(text.split("\r\n"))
                        .find(|(a, b)| a != b)
                        .map(|(a, b)| format!("python {a:?}\n  rust {b:?}"));
                    failures.push(format!(
                        "{name}: {filename} {line:?} {:?}",
                        expected.get("error")
                    ));
                }
            }
            Err(err) => {
                if expected.get("error") != Some(&json!(err.0)) {
                    failures.push(format!("{name}: error {:?}, expected {expected}", err.0));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn import_plans_are_identical() {
    let _guard = store();
    let _ = docstore::delete(storage::DOC);
    let mut failures = Vec::new();
    for case in cases("import") {
        let name = case["name"].as_str().unwrap();
        let opts = &case["opts"];
        let result = ags_import::run(
            case["text"].as_str().unwrap(),
            opts.get("project_name")
                .and_then(Value::as_str)
                .unwrap_or(""),
            opts.get("include_lab")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            opts.get("on_duplicate")
                .and_then(Value::as_str)
                .unwrap_or("skip"),
            None,
        )
        .expect("no server error");
        let expected = &case["expected"];
        match result {
            Ok(plan) => {
                let full = pyjson::compact(&plan.to_value());
                let public = pyjson::compact(&ags_import::public_plan(&plan));
                for (label, got, want) in [
                    ("plan", &full, &expected["plan"]),
                    ("public", &public, &expected["public"]),
                ] {
                    // The fixture was recorded on one day; a log without a start date gets the
                    // import day, so that day is today's date here.
                    let want = match recorded_day(
                        want.as_str().unwrap_or(""),
                        case["text"].as_str().unwrap_or(""),
                    ) {
                        Some(day) => want.as_str().unwrap_or("").replace(
                            &day,
                            &soilboring_server::config::local_today()
                                .format("%Y-%m-%d")
                                .to_string(),
                        ),
                        None => want.as_str().unwrap_or("").to_string(),
                    };
                    let want = want.as_str();
                    if got != want {
                        let at = got
                            .bytes()
                            .zip(want.bytes())
                            .position(|(a, b)| a != b)
                            .unwrap_or(0);
                        let from = at.saturating_sub(120);
                        failures.push(format!(
                            "{name} ({label}) differs at {at}:\n python …{}\n   rust …{}",
                            want.get(from..(at + 120).min(want.len())).unwrap_or(""),
                            got.get(from..(at + 120).min(got.len())).unwrap_or("")
                        ));
                    }
                }
            }
            Err(err) => {
                if expected.get("error") != Some(&json!(err.0)) {
                    failures.push(format!("{name}: error {:?}, expected {expected}", err.0));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Errors in the fixture's form (objects and lists in `input` left out).
fn comparable(errors: &models::PydErrors) -> Value {
    Value::Array(
        errors
            .errors
            .iter()
            .map(|e| {
                let input = match &e["input"] {
                    Value::Object(_) | Value::Array(_) => json!("<object>"),
                    other => other.clone(),
                };
                json!({"type": e["type"], "loc": e["loc"], "msg": e["msg"], "input": input})
            })
            .collect(),
    )
}

fn same(a: &Value, b: &Value) -> bool {
    pyjson::compact(a) == pyjson::compact(b)
}

#[test]
fn models_validate_like_pydantic() {
    let mut failures = Vec::new();
    for (i, case) in cases("models").iter().enumerate() {
        let kind = case["kind"].as_str().unwrap();
        let input = case["input"].as_object().cloned().unwrap_or_default();
        let expected = &case["expected"];
        let got: Value = match kind {
            "report" | "update" => match models::validate_report(&input, kind == "update") {
                Ok(dump) => json!({"ok": dump}),
                Err(errs) => json!({"errors": comparable(&errs)}),
            },
            "details" => match details::details_in(&input) {
                Ok(d) => json!({"ok": d.dump(), "expected_updated_at": d.expected_updated_at}),
                Err(errs) => json!({"errors": comparable(&errs)}),
            },
            _ => match details::photo_upload(&input) {
                Ok(p) => {
                    let decoded = match p.decoded() {
                        Ok(_) => "ok".to_string(),
                        Err(e) => e,
                    };
                    json!({"ok": {"content_type": p.content_type, "data_base64": p.data_base64,
                                  "caption": p.caption, "depth": p.depth, "borehole_id": p.borehole_id},
                           "decoded": decoded})
                }
                Err(errs) => json!({"errors": comparable(&errs)}),
            },
        };
        if !same(&got, expected) {
            failures.push(format!(
                "#{i} {kind} {}\n python {}\n   rust {}",
                pyjson::compact(&case["input"])
                    .chars()
                    .take(300)
                    .collect::<String>(),
                pyjson::compact(expected),
                pyjson::compact(&got)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases("models").len(),
        failures
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn csv_matches_python() {
    let _guard = store();
    let mut failures = Vec::new();
    for case in cases("csv_read") {
        let text = case["text"].as_str().unwrap();
        docstore::write_text(storage::DOC, text, false).unwrap();
        let got = match storage::load_reports() {
            Ok(rows) => json!({"rows": rows}),
            Err(soilboring_server::error::AppError::Internal(message)) => {
                json!({"error": message.replacen("reports.csv: ", "csv: ", 1)})
            }
            Err(err) => json!({"error": err.detail_text()}),
        };
        if !same(&got, &case["expected"]) {
            failures.push(format!(
                "{text:?}\n python {}\n   rust {}",
                case["expected"], got
            ));
        }
    }
    let _ = docstore::delete(storage::DOC);
    for case in cases("csv_write") {
        let rows = objects(&case["rows"]);
        let got = storage::render_csv(&rows);
        if case["expected"].as_str() != Some(got.as_str()) {
            failures.push(format!(
                "write {rows:?}\n python {:?}\n   rust {got:?}",
                case["expected"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The day the import fixture was recorded: the date given to logs without a start date that
/// does not come from the file itself.
fn recorded_day(plan: &str, file: &str) -> Option<String> {
    let marker = "No start date (LOCA_STAR); {date} is used.\",\"params\":{\"date\":\"";
    plan.match_indices(marker)
        .filter_map(|(at, _)| plan.get(at + marker.len()..at + marker.len() + 10))
        .find(|day| !file.contains(day) && !file.contains(&day.replace('-', "/")))
        .map(str::to_string)
}
