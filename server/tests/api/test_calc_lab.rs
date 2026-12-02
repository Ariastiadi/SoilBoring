//! Port of `backend/tests/test_calc_lab.py`: laboratory worksheets. The calculation tests are in
//! `tests/calc_lab.rs`; this module has the catalogue test (it reads the worksheet catalogue and
//! the record field rules) and the API tests.

use serde_json::{json, Map, Value};
use soilboring_server::error::AppResult;
use soilboring_server::{entities, records, sheets};

use crate::common::*;
use crate::test_lab_ext::{lab_example, lab_test_keys};

/// `pytest.approx(expected, abs=tol)` (default: relative 1e-6).
fn approx(actual: &Value, expected: f64, tol: Option<f64>) -> bool {
    let tol = tol.unwrap_or_else(|| (1e-6 * expected.abs()).max(1e-12));
    actual.as_f64().is_some_and(|a| (a - expected).abs() <= tol)
}

fn any_ref(_: &str, _: &str) -> AppResult<bool> {
    Ok(true)
}

#[test]
fn test_catalogue_examples_and_result_fields() {
    let keys = lab_test_keys();
    for key in [
        "moisture",
        "density",
        "specific_gravity",
        "grain_size",
        "atterberg",
        "compaction",
        "cbr_lab",
        "ucs",
        "triaxial",
        "triaxial_cu",
        "direct_shear",
        "consolidation",
        "swelling",
        "la_abrasion",
        "soundness",
        "slake_durability",
    ] {
        assert!(keys.iter().any(|k| k == key), "{key}");
        assert!(sheets::lab_results().contains_key(key), "{key}");
    }
    let pages: std::collections::HashMap<&str, &sheets::Sheet> = sheets::all_sheets(Some("page"))
        .into_iter()
        .filter(|s| s.group == "lab")
        .map(|s| (s.code.as_str(), s))
        .collect();
    assert!(
        pages["05.01"].link == "samples"
            && pages["05.02"].link == "samples"
            && pages["05.03"].link == "labsummary"
    );
    let raw_field = entities::get("lab_tests")
        .and_then(|e| e.field("raw"))
        .expect("lab_tests.raw");
    let mut codes = Vec::new();
    for sheet in sheets::all_sheets(Some("lab")) {
        codes.push(sheet.code.clone());
        assert!(
            !sheet.standards.is_empty()
                && !sheet.help.is_empty()
                && sheet.calc_fn().is_some()
                && sheet.example.as_object().is_some_and(|e| !e.is_empty()),
            "{}",
            sheet.key
        );
        // The example is already in the cleaned shape: cleaning it changes nothing that matters.
        let mut context = Map::new();
        context.insert("test_type".into(), json!(sheet.key));
        let cleaned =
            records::clean_value(raw_field, &sheet.example, "Test data", &context, &any_ref)
                .unwrap_or_else(|e| panic!("{}: {}", sheet.key, e.detail_text()));
        let mut clean = cleaned.as_object().cloned().expect("cleaned object");
        for (name, value) in sheet.example.as_object().expect("example") {
            if let Value::Array(rows) = value {
                let got: Vec<Value> = clean[name]
                    .as_array()
                    .expect("rows")
                    .iter()
                    .zip(rows)
                    .map(|(row, ex_row)| {
                        let mut out = Map::new();
                        for k in ex_row.as_object().expect("row").keys() {
                            out.insert(k.clone(), row[k].clone());
                        }
                        Value::Object(out)
                    })
                    .collect();
                assert_py_eq!(Value::Array(got), value, "{} {}", sheet.key, name);
            } else {
                assert_py_eq!(clean[name], value, "{} {}", sheet.key, name);
            }
        }
        if sheet.key == "triaxial_cu" {
            clean.insert("ring_factor".into(), json!(0.35)); // the template gives no calibration for this ring
        }
        let out = sheets::calculate("lab", &sheet.key, &clean)
            .unwrap_or_else(|e| panic!("{}: {}", sheet.key, e.0))
            .expect("a result");
        for k in ["summary", "method"] {
            assert!(
                out[k].as_str().is_some_and(|s| !s.is_empty()),
                "{} {k}",
                sheet.key
            );
        }
        assert!(
            out["values"].as_array().is_some_and(|v| !v.is_empty()),
            "{}",
            sheet.key
        );
        let allowed: Vec<&str> = sheets::lab_results()[&sheet.key]
            .iter()
            .filter_map(|f| f["name"].as_str())
            .collect();
        for k in out["lab"].as_object().expect("lab").keys() {
            assert!(allowed.contains(&k.as_str()), "{}: {k}", sheet.key);
        }
    }
    let mut sorted = codes.clone();
    sorted.sort();
    assert_eq!(codes, sorted);
    assert!(codes[0] == "05.04" && codes[codes.len() - 1] == "05.23");
}

/// `_lab(client, headers, test_type, raw, **extra)`
fn lab(
    app: &TestApp,
    headers: &Headers,
    test_type: &str,
    raw: Value,
    extra: Value,
) -> TestResponse {
    let body = merged(
        &json!({"borehole_id": "BH-1", "sample_ref": "UDS-1", "depth_top": 2, "test_type": test_type,
                "status": "done", "raw": raw}),
        extra,
    );
    app.post("/api/records/lab_tests")
        .json(body)
        .headers(headers)
        .send()
}

#[test]
fn test_saving_a_lab_test_calculates_its_results() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = lab(
        &app,
        &admin_headers,
        "atterberg",
        lab_example("atterberg"),
        json!({"results": {"ll": 99}}),
    );
    assert_eq!(res.status, 201, "{}", res.text());
    let rec = res.json();
    assert!(
        str_of(&rec["calc"]["summary"]).contains("LL = 27")
            && rec["summary"] == rec["calc"]["summary"]
    );
    assert!(approx(&rec["results"]["ll"], 27.0, None) && approx(&rec["results"]["pl"], 15.8, None));
    assert!(approx(&rec["results"]["pi"], 11.2, None));
    // Saved again unchanged: still valid.
    let again = app
        .put(&format!("/api/records/lab_tests/{}", str_of(&rec["id"])))
        .json(merged(
            &rec,
            json!({"expected_updated_at": rec["updated_at"]}),
        ))
        .headers(&admin_headers)
        .send();
    assert_eq!(again.status, 200, "{}", again.text());
    let moist = lab(
        &app,
        &admin_headers,
        "moisture",
        lab_example("moisture"),
        json!({}),
    )
    .json();
    assert!(
        approx(&moist["results"]["w"], 37.66, None)
            && approx(&moist["results"]["gamma_bulk"], 17.58, Some(0.01))
    );
    let grain = lab(
        &app,
        &admin_headers,
        "grain_size",
        merged(&lab_example("grain_size"), json!({"ll": 27, "pi": 11.2})),
        json!({}),
    )
    .json();
    assert!(approx(&grain["results"]["fines"], 96.31, Some(0.05)));
    assert!(grain["calc"]["charts"]
        .as_array()
        .is_some_and(|c| !c.is_empty()));
    // A half-filled worksheet is stored with the error instead of being refused.
    let half = lab(
        &app,
        &admin_headers,
        "direct_shear",
        json!({"specimens": [{"normal_stress": 0.5}], "readings": [{"displacement": 1, "dial_1": 10}]}),
        json!({}),
    );
    assert_eq!(half.status, 201);
    assert!(!str_of(&half.json()["calc"]["error"]).is_empty());
    // Invalid raw input is refused by the field rules.
    assert_eq!(
        lab(
            &app,
            &admin_headers,
            "moisture",
            json!({"specimens": [{"m_wet": "abc"}]}),
            json!({})
        )
        .status,
        422
    );
}

#[test]
fn test_worksheet_preview_endpoint() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/worksheets/calc")
        .json(json!({"kind": "lab", "key": "ucs", "data": lab_example("ucs")}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(approx(&res.json()["lab"]["qu"], 106.3, Some(0.1)));
    let bad = app
        .post("/api/worksheets/calc")
        .json(json!({"kind": "lab", "key": "ucs", "data": {"height": 10}}))
        .headers(&admin_headers)
        .send();
    assert!(bad.status == 422 && bad.detail() == "Diameter is required");
}
