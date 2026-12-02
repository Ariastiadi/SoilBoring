//! Port of `backend/tests/test_lab_ext.py`: lab tests 05.19–05.23 (chemistry, permeability, point
//! load, relative density, dispersivity). The calculation tests are in `tests/calc_lab_ext.rs`;
//! this module has the catalogue, API and analysis tests.

use serde_json::{json, Value};
use soilboring_server::calc::lab_ext as c;
use soilboring_server::{analysis_runner, entities, records, sheets};

use crate::common::*;

/// `[k for k, _ in LAB_TESTS]`: the test types of a laboratory test record.
pub fn lab_test_keys() -> Vec<String> {
    entities::get("lab_tests")
        .and_then(|e| e.field("test_type"))
        .map(|f| f.option_values())
        .unwrap_or_default()
}

/// `EXAMPLES[key]`
pub fn lab_example(key: &str) -> Value {
    sheets::get("lab", key)
        .map(|s| s.example.clone())
        .unwrap_or_else(|| panic!("no lab worksheet {key}"))
}

#[test]
fn test_new_sheets_are_registered_after_05_18() {
    let keys = lab_test_keys();
    let codes: std::collections::HashMap<&str, &str> = sheets::all_sheets(Some("lab"))
        .into_iter()
        .map(|s| (s.key.as_str(), s.code.as_str()))
        .collect();
    for (key, code) in [
        ("chemistry", "05.19"),
        ("permeability_lab", "05.20"),
        ("point_load", "05.21"),
        ("relative_density", "05.22"),
        ("dispersivity", "05.23"),
    ] {
        assert!(keys.iter().any(|k| k == key), "{key}");
        assert!(sheets::lab_results().contains_key(key), "{key}");
        assert_eq!(codes[key], code);
    }
    let index = |k: &str| keys.iter().position(|x| x == k).expect(k);
    assert_eq!(index("chemistry"), index("slake_durability") + 1);
}

#[test]
fn test_saved_lab_test_copies_results() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let body = json!({"borehole_id": "BH-001", "sample_ref": "UDS-1", "depth_top": 2, "test_type": "chemistry",
                      "status": "done", "raw": lab_example("chemistry")});
    let res = app
        .post("/api/records/lab_tests")
        .json(body)
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    assert!(
        res.json()["results"]["exposure"] == "S1"
            && str_of(&res.json()["summary"]).starts_with("Class = S1")
    );
}

#[test]
fn test_pile_analysis_gets_chemistry_notes() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    assert_eq!(
        app.post("/api/reports")
            .json(sample_report(json!({"BoreholeID": "BH-P"})))
            .headers(&admin_headers)
            .send()
            .status,
        201
    );
    let spt: Vec<Value> = [2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22]
        .iter()
        .map(|d| json!({"depth": d, "seat": 3, "inc1": 6, "inc2": 8}))
        .collect();
    let depth = json!({"layers": [{"top": 0, "base": 30, "uscs": "CL"}], "spt": spt});
    assert_eq!(
        app.put("/api/details/BH-P")
            .json(depth)
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    let data = json!({"borehole_id": "BH-P", "sample_ref": "S1", "depth_top": 3, "test_type": "chemistry",
                      "status": "done", "raw": {"soil": [{"so4_pct": 0.5, "resistivity": 900}]}});
    records::save(
        "lab_tests",
        data.as_object().expect("object"),
        "admin@example.com",
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("records.save: {}", e.detail_text()));
    let out = analysis_runner::run(
        "pile",
        &json!({"borehole_id": "BH-P", "diameter": 0.6, "length": 12}),
    )
    .unwrap_or_else(|e| panic!("analysis_runner.run: {}", e.detail_text()));
    let notes: Vec<String> = out["notes"]
        .as_array()
        .map(|a| a.iter().map(str_of).collect())
        .unwrap_or_default();
    assert!(notes.contains(&c::pile_sulfate_note("S2").expect("S2").to_string()));
    assert!(notes.contains(&c::PILE_STEEL_NOTE.to_string()));
    assert!(out["Qallow"].as_f64().is_some_and(f64::is_finite));
}
