//! Port of `backend/tests/test_field_qc.py`: daily report upgrade, sand cone, DCP, pre-drilling
//! checklist and monitoring instruments. The calculation tests are unit tests in
//! `src/calc/field/tests.rs`, `src/calc/qc/tests.rs` and `src/monitor_tests.rs`; this module has
//! the catalogue test and the API test.

use serde_json::{json, Map, Value};
use soilboring_server::error::AppResult;
use soilboring_server::{entities, records, sheets};

use crate::common::*;

fn any_ref(_: &str, _: &str) -> AppResult<bool> {
    Ok(true)
}

/// `clean(key, data)`: a worksheet's data cleaned by the field rules of `field_activities.data`.
pub fn clean_field(key: &str, data: &Value) -> Map<String, Value> {
    let field = entities::get("field_activities")
        .and_then(|e| e.field("data"))
        .expect("field_activities.data");
    let mut context = Map::new();
    context.insert("method".into(), json!(key));
    records::clean_value(field, data, "Worksheet", &context, &any_ref)
        .unwrap_or_else(|e| panic!("{key}: {}", e.detail_text()))
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// `{o[0] for o in ENTITIES["field_activities"].field("method").options}`
pub fn field_methods() -> Vec<String> {
    entities::get("field_activities")
        .and_then(|e| e.field("method"))
        .map(|f| f.option_values())
        .unwrap_or_default()
}

// --------------------------------------------------------------------------- catalogue and numbering

#[test]
fn test_new_sheets_are_numbered_and_their_examples_calculate() {
    // {s.key: s.code for s in sheets.all_sheets()}: a later sheet with the same key wins.
    let mut codes = std::collections::HashMap::new();
    for s in sheets::all_sheets(None) {
        codes.insert(s.key.as_str(), s.code.as_str());
    }
    assert!(
        codes["predrill_checklist"] == "01.05"
            && codes["sand_cone"] == "03.09"
            && codes["dcp"] == "03.10"
    );
    assert!(
        codes["monitoring_page"] == "03.11"
            && sheets::get("page", "monitoring_page").expect("page").link == "monitoring"
    );
    for key in ["predrill_checklist", "sand_cone", "dcp", "daily_report"] {
        let sheet = sheets::get("field", key).expect("sheet");
        let out = sheets::calculate("field", key, &clean_field(key, &sheet.example))
            .unwrap_or_else(|e| panic!("{key}: {}", e.0))
            .expect("a result");
        assert!(
            !str_of(&out["summary"]).is_empty() && !str_of(&out["method"]).is_empty(),
            "{key}"
        );
        let has_code = sheet.standards.iter().any(|s| !str_of(&s[0]).is_empty());
        assert!(has_code || key == "daily_report", "{key}");
    }
    let methods = field_methods();
    for m in ["predrill_checklist", "sand_cone", "dcp"] {
        assert!(methods.iter().any(|x| x == m), "{m}");
    }
}

// --------------------------------------------------------------------------- monitoring instruments

#[test]
fn test_instruments_roles_and_api() {
    let app = TestApp::new();
    let _admin_headers = app.admin_headers();
    let (e, p) = app.make_user("crew@example.com", DEFAULT_PASSWORD, "general");
    let field = app.login_headers(&e, &p);
    let (e, p) = app.make_user("lab@example.com", DEFAULT_PASSWORD, "lab");
    let lab = app.login_headers(&e, &p);
    let body = json!({"code": "PZ-01", "type": "vw_piezometer", "unit": "kPa", "alarm_on": "above", "alert_level": 40,
                      "action_level": 60,
                      "readings": [{"date": "2026-10-01", "value": 20}, {"date": "2026-10-03", "value": 45}]});
    let res = app
        .post("/api/records/instruments")
        .json(body.clone())
        .headers(&field)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    let rec = res.json();
    assert!(rec["alarm_state"] == "alert" && rec["latest_date"] == "2026-10-03");
    assert_py_eq!(rec["rate_per_day"], json!(12.5));
    assert_eq!(
        app.post("/api/records/instruments")
            .json(merged(&body, json!({"code": "PZ-02"})))
            .headers(&lab)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.get("/api/records/instruments")
            .headers(&lab)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.post("/api/records/instruments")
            .json(merged(
                &body,
                json!({"readings": [{"date": "01/10/2026", "value": 1}]})
            ))
            .headers(&field)
            .send()
            .status,
        422
    );
    let schema = app.get("/api/schemas").headers(&lab).send().json()["instruments"].clone();
    assert!(schema["can_read"] == true && schema["can_create"] != true);
    let first = num(&rec["results"]["values"][0]["value"]);
    assert!((first - 45.0).abs() <= 1e-9 * 45.0);
}
