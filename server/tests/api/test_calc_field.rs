//! Port of `backend/tests/test_calc_field.py`: field worksheets. The calculation tests are unit
//! tests in `src/calc/field/tests.rs`; this module has the catalogue test (it reads the worksheet
//! catalogue and the record field rules) and the API test.

use serde_json::json;
use soilboring_server::sheets;

use crate::common::*;
use crate::test_field_qc::{clean_field, field_methods};

#[test]
fn test_catalogue_and_examples_validate_and_calculate() {
    let keys: Vec<&str> = sheets::all_sheets(Some("field"))
        .into_iter()
        .map(|s| s.key.as_str())
        .collect();
    for key in [
        "coordinates",
        "work_instruction",
        "daily_report",
        "hse_report",
        "gps_point",
        "gps_logsheet",
        "topographic",
        "traverse",
        "levelling",
        "benchmark",
        "pocket_penetrometer",
        "spt_corrected",
        "fvst",
        "perm_falling",
        "perm_constant",
        "perm_rising",
        "lugeon",
        "test_pit",
        "cbr_field",
        "plt",
        "resistivity_1d",
        "resistivity_2d",
        "downhole",
        "crosshole",
        "thermal_resistivity",
    ] {
        assert!(keys.contains(&key), "{key}");
    }
    // {s.key: s for s in sheets.all_sheets("page")}: a later page with the same key wins.
    let mut pages = std::collections::HashMap::new();
    for s in sheets::all_sheets(Some("page")) {
        pages.insert(s.key.as_str(), s);
    }
    assert!(
        pages["boreholes_page"].link == "boreholes"
            && pages["cpt_page"].link == "cpt"
            && pages["cptu_page"].code == "03.05"
    );
    let groups: Vec<String> = sheets::field_groups()
        .iter()
        .map(|g| str_of(&g[0]))
        .collect();
    let methods = field_methods();
    for s in sheets::all_sheets(Some("field")) {
        assert!(
            groups.contains(&s.group)
                && s.calc_fn().is_some()
                && !s.help.is_empty()
                && methods.contains(&s.key),
            "{}",
            s.key
        );
        if s.example.as_object().is_some_and(|e| !e.is_empty()) {
            let example = clean_field(&s.key, &s.example);
            let out = sheets::calculate("field", &s.key, &example)
                .unwrap_or_else(|e| panic!("{}: {}", s.key, e.0))
                .expect("a result");
            assert!(!str_of(&out["summary"]).is_empty(), "{}", s.key);
        }
    }
    // examples carry no personal names
    let catalog = serde_json::to_string(&sheets::catalog()).unwrap_or_default();
    assert!(!catalog.contains("name removed"));
}

#[test]
fn test_field_worksheet_round_trip() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let body = json!({"code": "BH-21", "type": "geotechnical", "method": "spt_corrected", "date": "2026-10-01",
                      "data": sheets::get("field", "spt_corrected").expect("sheet").example});
    let res = app
        .post("/api/records/field_activities")
        .json(body)
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    let rec = res.json();
    assert!(
        !str_of(&rec["results_calc"]["summary"]).is_empty()
            && str_of(&rec["summary"]).starts_with("Tests = 16")
    );
    assert_eq!(
        rec["results_calc"]["tables"][0]["title"],
        json!("SPT corrections")
    );
    // A half-filled worksheet is stored with the calculation error.
    let res = app
        .post("/api/records/field_activities")
        .json(
            json!({"code": "T-1", "type": "survey", "method": "traverse", "date": "2026-10-01",
                     "data": {"stations": [{"station": "A", "angle_d": 90}]}}),
        )
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    assert!(!str_of(&res.json()["results_calc"]["error"]).is_empty());
    // Preview without saving, and the catalogue lists the pages and standards.
    let res = app
        .post("/api/worksheets/calc")
        .json(json!({"kind": "field", "key": "levelling", "data": {"start_elevation": 10, "readings": [
            {"point": "BM", "bs": 1.0}, {"point": "BM", "fs": 1.002, "distance": 100}]}}))
        .headers(&admin_headers)
        .send();
    assert!(res.status == 200 && str_of(&res.json()["summary"]).starts_with("Misclosure = -2"));
    let list = app
        .get("/api/worksheets")
        .headers(&admin_headers)
        .send()
        .json();
    // {s["key"]: s for s in ...}: a later entry with the same key wins.
    let mut cat = std::collections::HashMap::new();
    for s in list.as_array().expect("catalogue") {
        cat.insert(str_of(&s["key"]), s.clone());
    }
    assert!(cat["fvst"]["standards"][0][0] == "ASTM D2573" && cat["cpt_page"]["link"] == "cpt");
}
