//! Port of `backend/tests/test_ags_import.py`: AGS4 import (parse, validate, preview,
//! duplicates) and the export -> import round trip.
//!
//! `test_validation_messages` and `test_ags3_file` call `ags_import.run` directly; they are the
//! unit tests `ags_import::tests::validation_messages` and `ags_import::tests::ags3_file`.

use std::collections::HashMap;

use serde_json::{json, Map, Value};
use soilboring_server::{ags, details, docstore, records, storage};

use crate::common::*;

const PROJECT: &str = "Jembatan Kali";

/// `_seed(client, headers)`: two logs with depth data, as a user would enter them.
fn seed(app: &TestApp, headers: &Headers) {
    let logs = [
        sample_report(
            json!({"BoreholeID": "BH-01", "ProjectName": PROJECT, "SiteName": "Abutment A",
            "Latitude": "-6.176", "Longitude": "106.865", "GroundElevation_mRL": "8.5", "BoreholeDiameter_mm": "150",
            "CasingInstalled_mm": "100", "DrillRig": "Rig 3", "SoilDescription": "Lempung lanau abu-abu",
            "USCS_Class": "CH", "Avg_SPT_N60": "27.5", "LoggingGeologist": "Geolog A", "GroundwaterDepth_m": "3.2"}),
        ),
        sample_report(
            json!({"BoreholeID": "BH-02", "ProjectName": PROJECT, "SiteName": "Pier 1",
            "DrillingMethod": "Coring + SPT", "CoreSize": "HQ", "GroundwaterEncountered": false,
            "GroundwaterDepth_m": "", "FinalDepth_m": "12", "Remarks": "Batuan lapuk"}),
        ),
    ];
    for log in logs {
        assert_eq!(
            app.post("/api/reports")
                .json(log)
                .headers(headers)
                .send()
                .status,
            201
        );
    }
    let depth = json!({
        "BH-01": {
            "layers": [{"top": 0, "base": 3.5, "uscs": "CH", "description": "Lempung lunak abu-abu"},
                       {"top": 3.5, "base": 30, "uscs": "SM", "description": "Pasir lanauan"}],
            "spt": [{"depth": 2, "seat": 1, "inc1": 2, "inc2": 3}, {"depth": 4.5, "seat": 8, "inc1": 12, "inc2": 15, "remarks": "keras"},
                    {"depth": 27, "seat": 20, "inc1": 50, "penetration_mm": 80},
                    {"depth": 29, "seat": 15, "inc1": 30, "inc2": 20, "penetration_mm": 230}],
            "samples": [{"top": 1.5, "base": 2, "type": "U", "ref": "UDS-1"}, {"top": 6, "type": "D", "ref": "D1"}],
            "core": [],
        },
        "BH-02": {
            "layers": [{"top": 0, "base": 12, "uscs": "XX", "description": "Batuan lapuk"}],
            "spt": [],
            "samples": [],
            "core": [{"top": 6, "base": 9, "tcr": 95, "scr": 80, "rqd": 60, "remarks": "retak"}],
        },
    });
    for (bid, body) in depth.as_object().unwrap() {
        assert_eq!(
            app.put(&format!("/api/details/{bid}"))
                .json(body.clone())
                .headers(headers)
                .send()
                .status,
            200
        );
    }
}

/// `_export()`
fn export() -> String {
    let reports = storage::load_reports().unwrap();
    let depth = details::all_details().unwrap();
    ags::build_ags(PROJECT, &reports, None, Some(&depth))
        .unwrap_or_else(|e| panic!("{}", e.0))
        .1
}

/// `_post(client, headers, text, path=..., **opts)`
fn post(app: &TestApp, headers: &Headers, text: &str, path: &str, opts: Value) -> TestResponse {
    app.post(path)
        .json(merged(
            &json!({"filename": "test.ags", "content": text}),
            opts,
        ))
        .headers(headers)
        .send()
}

const PREVIEW: &str = "/api/import/ags/preview";
const IMPORT: &str = "/api/import/ags";

/// `_same_number(a, b)`
fn same_number(a: &Value, b: &Value) -> bool {
    let blank = |v: &Value| v.is_null() || v == "";
    if blank(a) || blank(b) {
        return blank(a) && blank(b);
    }
    let f = |v: &Value| {
        str_of(v)
            .trim()
            .parse::<f64>()
            .unwrap_or_else(|_| panic!("not a number: {v}"))
    };
    (f(a) - f(b)).abs() < 1e-4
}

fn by_id(rows: Vec<Map<String, Value>>) -> HashMap<String, Map<String, Value>> {
    rows.into_iter()
        .map(|r| (str_of(&r["BoreholeID"]), r))
        .collect()
}

fn actions(plan: &Value) -> Vec<String> {
    let mut out: Vec<String> = plan["boreholes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| str_of(&b["action"]))
        .collect();
    out.sort();
    out.dedup();
    out
}

fn group_uses(plan: &Value) -> HashMap<String, String> {
    plan["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (str_of(&g["group"]), str_of(&g["use"])))
        .collect()
}

#[test]
fn test_round_trip_export_import_gives_the_same_data() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    seed(&app, &admin_headers);
    let before_logs = by_id(storage::load_reports().unwrap());
    let before_depth = details::all_details().unwrap();
    let text = export();
    docstore::reset_all_for_tests().unwrap(); // a fresh install
    let (email, password) = app.make_user("admin@example.com", DEFAULT_PASSWORD, "admin");
    let headers = app.login_headers(&email, &password);
    let preview = post(&app, &headers, &text, PREVIEW, json!({}));
    assert_eq!(preview.status, 200, "{}", preview.text());
    let body = preview.json();
    assert!(
        body["errors"] == json!([])
            && body["format"] == "AGS4"
            && body["project"]["file"] == PROJECT
    );
    let plan: HashMap<String, String> = body["boreholes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (str_of(&b["id"]), str_of(&b["action"])))
        .collect();
    assert_eq!(
        plan,
        HashMap::from([
            ("BH-01".to_string(), "create".to_string()),
            ("BH-02".to_string(), "create".to_string())
        ])
    );
    assert_eq!(group_uses(&body)["GEOL"], "Strata");
    let res = post(&app, &headers, &text, IMPORT, json!({}));
    assert_eq!(res.status, 200, "{}", res.text());
    assert_py_eq!(res.json()["created"], json!(2));
    let after_logs = by_id(storage::load_reports().unwrap());
    let numeric = [
        "Latitude",
        "Longitude",
        "GroundElevation_mRL",
        "BoreholeDiameter_mm",
        "TargetDepth_m",
        "FinalDepth_m",
        "CasingInstalled_mm",
        "GroundwaterDepth_m",
        "Avg_SPT_N60",
    ];
    for (bid, old) in &before_logs {
        let new = &after_logs[bid];
        for key in storage::HEADERS {
            if key == "SubmittedBy" {
                continue;
            }
            let (a, b) = (
                old.get(key).cloned().unwrap_or(Value::Null),
                new.get(key).cloned().unwrap_or(Value::Null),
            );
            if numeric.contains(&key) {
                assert!(same_number(&a, &b), "{bid} {key} {a} {b}");
            } else {
                assert_eq!(a, b, "{bid} {key}");
            }
        }
    }
    let after_depth = details::all_details().unwrap();
    for (bid, old) in &before_depth {
        for part in ["layers", "spt", "samples", "core"] {
            assert_py_eq!(old[part], after_depth[bid][part], "{bid} {part}");
        }
    }
    // Exporting again gives the same file (apart from the date line).
    let tail = |t: &str| -> Vec<String> {
        t.replace("\r\n", "\n")
            .split('\n')
            .skip(10)
            .map(str::to_string)
            .collect()
    };
    assert_eq!(tail(&export()), tail(&text));
}

#[test]
fn test_duplicates_are_skipped_or_overwritten() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    seed(&app, &admin_headers);
    let text = export().replace("Lempung lunak abu-abu", "Lempung sangat lunak");
    let skip = post(&app, &admin_headers, &text, PREVIEW, json!({})).json();
    assert!(actions(&skip) == ["skip"] && skip["can_import"] == false);
    assert_eq!(
        post(&app, &admin_headers, &text, IMPORT, json!({})).status,
        409
    );
    let over = post(
        &app,
        &admin_headers,
        &text,
        PREVIEW,
        json!({"on_duplicate": "overwrite"}),
    )
    .json();
    assert_eq!(actions(&over), ["overwrite"]);
    let res = post(
        &app,
        &admin_headers,
        &text,
        IMPORT,
        json!({"on_duplicate": "overwrite"}),
    )
    .json();
    assert_py_eq!(res["updated"], json!(2));
    assert_eq!(
        details::get_details("BH-01").unwrap()["layers"][0]["description"],
        "Lempung sangat lunak"
    );
    // The owner of a log stays the person who submitted it.
    assert_eq!(
        storage::get_report("BH-01").unwrap().unwrap()["SubmittedBy"],
        "admin@example.com"
    );
}

#[test]
fn test_general_user_cannot_overwrite_someone_elses_log_and_lab_cannot_import() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    seed(&app, &admin_headers);
    let text = export();
    let (email, password) = app.make_general("worker@example.com");
    let worker = app.login_headers(&email, &password);
    let plan = post(
        &app,
        &worker,
        &text,
        PREVIEW,
        json!({"on_duplicate": "overwrite"}),
    )
    .json();
    assert_eq!(actions(&plan), ["skip"]);
    assert!(plan["boreholes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| str_of(&m["text"]).contains("Only the person who submitted"))));
    let (email, password) = app.make_user("lab@example.com", DEFAULT_PASSWORD, "lab");
    let lab = app.login_headers(&email, &password);
    assert_eq!(post(&app, &lab, &text, PREVIEW, json!({})).status, 403);
}

#[test]
fn test_not_an_ags_file() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = post(
        &app,
        &admin_headers,
        "BoreholeID,ProjectName\nBH-1,X\n",
        PREVIEW,
        json!({}),
    );
    assert!(res.status == 422 && res.detail().contains("not an AGS4 file"));
}

fn lab_file() -> String {
    let lines = [
        r#""GROUP","PROJ""#,
        r#""HEADING","PROJ_ID","PROJ_NAME","PROJ_CONT""#,
        r#""UNIT","","","""#,
        r#""TYPE","ID","X","X""#,
        r#""DATA","P2","Gudang Pelabuhan","PT Contoh Geoteknik""#,
        "",
        r#""GROUP","LOCA""#,
        r#""HEADING","LOCA_ID","LOCA_TYPE","LOCA_FDEP","LOCA_STAR","LOCA_ENDD""#,
        r#""UNIT","","","m","yyyy-mm-dd","yyyy-mm-dd""#,
        r#""TYPE","ID","PA","2DP","DT","DT""#,
        r#""DATA","BH-L1","RC","20.00","2026-02-01","2026-02-03""#,
        "",
        r#""GROUP","ISPT""#,
        concat!(
            r#""HEADING","LOCA_ID","ISPT_TOP","ISPT_SEAT","ISPT_NVAL","ISPT_INC3","ISPT_INC4","ISPT_INC5","ISPT_INC6","#,
            r#""ISPT_PEN3","ISPT_PEN4","ISPT_PEN5","ISPT_PEN6""#
        ),
        r#""UNIT","","m","","","","","","","mm","mm","mm","mm""#,
        r#""TYPE","ID","2DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP","0DP""#,
        r#""DATA","BH-L1","3.00","4","22","5","5","6","6","75","75","75","75""#,
        "",
        r#""GROUP","SAMP""#,
        r#""HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","SAMP_BASE""#,
        r#""UNIT","","m","","","","m""#,
        r#""TYPE","ID","2DP","X","PA","ID","2DP""#,
        r#""DATA","BH-L1","2.00","UDS-1","U","S1","2.50""#,
        r#""DATA","BH-L1","5.00","W-1","W","S2","""#,
        "",
        r#""GROUP","LLPL""#,
        r#""HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LLPL_LL","LLPL_PL","LLPL_PI","LLPL_METH""#,
        r#""UNIT","","m","","","","%","%","","""#,
        r#""TYPE","ID","2DP","X","PA","ID","0DP","XN","0DP","X""#,
        r#""DATA","BH-L1","2.00","UDS-1","U","S1","62","28","34","ASTM D4318""#,
        "",
        r#""GROUP","LNMC""#,
        r#""HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LNMC_MC""#,
        r#""UNIT","","m","","","","%""#,
        r#""TYPE","ID","2DP","X","PA","ID","X""#,
        r#""DATA","BH-L1","2.00","UDS-1","U","S1","41.5""#,
        "",
        r#""GROUP","GRAG""#,
        r#""HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","GRAG_GRAV","GRAG_SAND","GRAG_SILT","GRAG_CLAY","GRAG_FINE""#,
        r#""UNIT","","m","","","","%","%","%","%","%""#,
        r#""TYPE","ID","2DP","X","PA","ID","1DP","1DP","1DP","1DP","1DP""#,
        r#""DATA","BH-L1","2.00","UDS-1","U","S1","0.0","12.5","45.0","42.5","87.5""#,
        "",
        r#""GROUP","LDEN""#,
        r#""HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","LDEN_BDEN","LDEN_DDEN""#,
        r#""UNIT","","m","","","","g/cm3","Mg/m3""#,
        r#""TYPE","ID","2DP","X","PA","ID","2DP","2DP""#,
        r#""DATA","BH-L1","2.00","UDS-1","U","S1","1.75","1.24""#,
        "",
        r#""GROUP","GCHM""#,
        r#""HEADING","LOCA_ID","SAMP_TOP","SAMP_REF","SAMP_TYPE","SAMP_ID","GCHM_CODE","GCHM_METH","GCHM_TTYP","GCHM_RESL","GCHM_UNIT""#,
        r#""UNIT","","m","","","","","","","","""#,
        r#""TYPE","ID","2DP","X","PA","ID","PA","X","PA","U","PU""#,
        r#""DATA","BH-L1","5.00","W-1","W","S2","pH","","LAB","6.4","""#,
        r#""DATA","BH-L1","5.00","W-1","W","S2","SO4","","LAB","1650","mg/l""#,
        r#""DATA","BH-L1","5.00","W-1","W","S2","Cl","","LAB","320","mg/l""#,
        "",
        r#""GROUP","MCVG""#,
        r#""HEADING","LOCA_ID","SAMP_TOP""#,
        r#""UNIT","","m""#,
        r#""TYPE","ID","2DP""#,
        r#""DATA","BH-L1","2.00""#,
    ];
    lines.join("\r\n") + "\r\n"
}

fn lab_tests() -> HashMap<String, Map<String, Value>> {
    records::list_records("lab_tests")
        .unwrap()
        .into_iter()
        .map(|t| (str_of(&t["test_type"]), t))
        .collect()
}

#[test]
fn test_lab_groups_become_lab_results() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let lab = lab_file();
    let plan = post(&app, &admin_headers, &lab, PREVIEW, json!({})).json();
    let bh = &plan["boreholes"][0];
    assert!(bh["action"] == "create");
    assert_py_eq!(bh["lab"], json!(5));
    assert_py_eq!(bh["spt"], json!(1));
    let warnings = plan["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w["params"]["group"] == "MCVG"));
    assert!(!warnings.iter().any(|w| w["params"]["group"] == "LDEN")); // g/cm3 is the same as Mg/m3
    let res = post(&app, &admin_headers, &lab, IMPORT, json!({})).json();
    assert!(
        py_eq(&res["created"], &json!(1)) && py_eq(&res["lab_created"], &json!(5)),
        "{res}"
    );
    let spt = details::get_details("BH-L1").unwrap()["spt"][0].clone();
    assert_py_eq!(
        json!([spt["seat"], spt["inc1"], spt["inc2"], spt["penetration_mm"]]),
        json!([4, 10, 12, null])
    ); // 75 mm increments summed
    let tests = lab_tests();
    assert_py_eq!(
        tests["atterberg"]["results"],
        json!({"ll": 62.0, "pl": 28.0, "pi": 34.0})
    );
    assert!(tests["atterberg"]["standard"] == "ASTM D4318");
    assert_py_eq!(tests["atterberg"]["depth_base"], json!(2.5));
    assert_py_eq!(tests["moisture"]["results"]["w"], json!(41.5));
    assert_py_eq!(tests["grain_size"]["results"]["fines"], json!(87.5));
    assert_py_eq!(
        tests["density"]["results"],
        json!({"gamma_bulk": 17.17, "gamma_dry": 12.16})
    ); // 1.75 and 1.24 Mg/m³ × 9.81
    let chem = &tests["chemistry"]["results"];
    assert_py_eq!(chem["ph_water"], json!(6.4));
    assert_py_eq!(chem["so4_water"], json!(1650));
    assert_py_eq!(chem["cl_water"], json!(320));
    assert_eq!(
        storage::get_report("BH-L1").unwrap().unwrap()["DrillingMethod"],
        "Coring + SPT"
    ); // LOCA_TYPE RC
       // A second import finds the results and skips them; with overwrite they are updated.
    let again = post(&app, &admin_headers, &lab, PREVIEW, json!({})).json();
    assert_py_eq!(again["totals"]["lab_create"], json!(0));
    let over = post(
        &app,
        &admin_headers,
        &lab.replace(r#""62","28","34""#, r#""64","28","36""#),
        IMPORT,
        json!({"on_duplicate": "overwrite"}),
    )
    .json();
    assert_py_eq!(over["lab_updated"], json!(5));
    let tests = lab_tests();
    assert_py_eq!(tests["atterberg"]["results"]["ll"], json!(64.0));
    assert_eq!(records::list_records("lab_tests").unwrap().len(), 5);
}

#[test]
fn test_lab_groups_can_be_left_out() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let plan = post(
        &app,
        &admin_headers,
        &lab_file(),
        PREVIEW,
        json!({"include_lab": false}),
    )
    .json();
    assert_py_eq!(plan["boreholes"][0]["lab"], json!(0));
    assert_eq!(group_uses(&plan)["LLPL"], "Not imported");
}
