//! Port of `backend/tests/test_tools.py`: coordinates, KML export, CPT interpretation, seismic
//! site class, bearing table, sample register.
//!
//! The direct-call tests of `geo`, `cpt_calc` and `seismic` are unit tests next to the code
//! (see `server/tests/PORTING_ptA.md`).

use serde_json::{json, Value};
use soilboring_server::sheets;

use crate::common::*;

fn run_analysis(app: &TestApp, body: Value, headers: &Headers) -> TestResponse {
    app.post("/api/analyses/run")
        .json(body)
        .headers(headers)
        .send()
}

#[test]
fn test_analyses_endpoint_new_types() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = run_analysis(
        &app,
        json!({"type": "bearing_table", "inputs": {
            "B_list": "1 2", "Df_list": "1", "c": 5, "phi_deg": 30, "gamma": 18, "fs": 2.5}}),
        &admin_headers,
    );
    assert_eq!(res.status, 200, "{}", res.text());
    let body = res.json();
    assert_eq!(body["tables"][0]["rows"][0].as_array().unwrap().len(), 3);
    assert!(str_of(&body["notes"][0]).contains("SNI 8460"));
    let res = run_analysis(
        &app,
        json!({"type": "site_class", "inputs": {
            "pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": [{"top": 0, "base": 30, "vs": 250}]}}),
        &admin_headers,
    );
    assert!(res.status == 200 && str_of(&res.json()["summary"]).contains("SD"));
    assert_eq!(
        run_analysis(
            &app,
            json!({"type": "bearing_table", "inputs": {"B_list": "x"}}),
            &admin_headers
        )
        .status,
        422
    );
}

#[test]
fn test_coordinates_endpoint_and_kml() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/tools/coordinates")
        .json(json!({"rows": [
            {"name": "A", "latitude": -6.2, "longitude": 106.8},
            {"name": "B", "easting": 699163.391, "northing": 9314348.962, "zone": 48, "hemisphere": "S"},
            {"name": "C"},
        ]}))
        .headers(&admin_headers)
        .send();
    let rows = res.json();
    assert_py_eq!(rows[0]["zone"], json!(48));
    assert!((num(&rows[1]["latitude"]) + 6.2).abs() < 1e-6);
    assert!(rows[2].get("error").is_some());
    let res = app
        .post("/api/tools/kml")
        .json(json!({"name": "Titik", "points": [{"name": "A", "latitude": -6.2, "longitude": 106.8}]}))
        .headers(&admin_headers)
        .send();
    assert!(res.status == 200 && res.text().contains("<kml"));
    assert!(res.h("content-disposition").contains("attachment"));
}

#[test]
fn test_project_kml_and_sample_register() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let c = app
        .post("/api/records/clients")
        .json(json!({"name": "Klien", "type": "private"}))
        .headers(&admin_headers)
        .send()
        .json();
    let p = app
        .post("/api/records/projects")
        .json(json!({"code": "K-1", "name": "Proyek Peta", "client_id": c["id"], "status": "ongoing"}))
        .headers(&admin_headers)
        .send()
        .json();
    let pid = str_of(&p["id"]);
    let kml_url = format!("/api/export/kml?project_id={pid}");
    assert_eq!(app.get(&kml_url).headers(&admin_headers).send().status, 422);
    let report = json!({"BoreholeID": "BH-K1", "ProjectName": "Proyek Peta", "SiteName": "A", "StartDate": "2026-10-01",
        "EndDate": "2026-10-02", "DrillingMethod": "Coring + SPT", "FinalDepth_m": "10", "Contractor": "X",
        "Latitude": "-6.3", "Longitude": "106.9"});
    assert_eq!(
        app.post("/api/reports")
            .json(report)
            .headers(&admin_headers)
            .send()
            .status,
        201
    );
    let details = json!({"layers": [], "spt": [], "core": [], "photos": [],
        "samples": [{"top": 2.0, "base": 2.5, "type": "U", "ref": "UDS-1"}, {"top": 5.0, "base": 5.45, "type": "D", "ref": "D-2"}]});
    assert_eq!(
        app.put("/api/details/BH-K1")
            .json(details)
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    let cpt = json!({"test_id": "S-1", "project_id": p["id"], "date": "2026-10-03", "latitude": -6.301, "longitude": 106.901,
        "readings": [{"depth": 0.2, "qc": 5, "fs": 0.2}, {"depth": 0.4, "qc": 8, "fs": 0.3}]});
    let saved = app
        .post("/api/records/cpt")
        .json(cpt)
        .headers(&admin_headers)
        .send()
        .json();
    assert_py_eq!(saved["utm"]["zone"], json!(48));
    assert!(str_of(&saved["summary"]).contains("Maximum qt"));
    let res = app.get(&kml_url).headers(&admin_headers).send();
    assert!(res.status == 200 && res.text().contains("BH-K1") && res.text().contains("S-1"));
    let lab = json!({"borehole_id": "BH-K1", "sample_ref": "UDS-1", "depth_top": 2.0, "test_type": "moisture", "status": "requested"});
    assert_eq!(
        app.post("/api/records/lab_tests")
            .json(lab)
            .headers(&admin_headers)
            .send()
            .status,
        201
    );
    let samples = app
        .get("/api/samples?project=Proyek%20Peta")
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(pluck(&samples, "ref"), ["UDS-1", "D-2"]);
    assert!(samples[0]["tests"][0]["status"] == "requested" && samples[1]["tests"] == json!([]));
    assert_eq!(
        app.get("/api/samples?project=Other")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );
}

#[test]
fn test_rate_buildup_tiers_and_quote_price_checks() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let rate = json!({"code": "FLD-01", "description": "Bor tanah", "unit": "m", "price": 300000, "internal_price": 250000,
        "min_price": 200000,
        "buildup": [
            {"section": "equipment", "description": "Rig", "qty": 1, "unit_cost": 180_000_000, "life_hours": 46720, "coef": 0.667},
            {"section": "labour", "description": "Crew per day", "qty": 1, "unit_cost": 1_466_743, "life_hours": 8, "coef": 0.667},
        ],
        "contingency_pct": 5, "risk_pct": 3, "margin_internal_pct": 30, "margin_client_pct": 60, "rounding": "1000"});
    let res = app
        .post("/api/records/rates")
        .json(rate)
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    let r = res.json();
    let hpj = 180_000_000.0 / 46720.0 * 0.667 + 1_466_743.0 / 8.0 * 0.667;
    assert!((num(&r["cost_unit"]) - py_round(hpj)).abs() <= 1.0);
    let base = hpj * 1.05 * 1.03;
    assert_eq!(
        num(&r["suggested_internal"]),
        (base * 1.3 / 1000.0).ceil() * 1000.0
    );
    assert_eq!(
        num(&r["suggested_client"]),
        (base * 1.6 / 1000.0).ceil() * 1000.0
    );
    let c = app
        .post("/api/records/clients")
        .json(json!({"name": "Grup", "type": "private", "pricing_tier": "internal"}))
        .headers(&admin_headers)
        .send()
        .json();
    let p = app
        .post("/api/records/projects")
        .json(json!({"code": "Q-1", "name": "Q", "client_id": c["id"], "status": "tender"}))
        .headers(&admin_headers)
        .send()
        .json();
    let item = json!({"rate_id": r["id"], "description": "Bor", "unit": "m", "qty": 10});
    let q = app
        .post("/api/records/quotes")
        .json(
            json!({"project_id": p["id"], "date": "2026-10-01", "status": "draft",
                     "items": [merged(&item, json!({"unit_price": 240000}))]}),
        )
        .headers(&admin_headers)
        .send()
        .json();
    assert!(str_of(&q["price_check"]).contains("FLD-01"));
    let res = app
        .post("/api/records/quotes")
        .json(
            json!({"project_id": p["id"], "date": "2026-10-01", "status": "draft",
                     "items": [merged(&item, json!({"unit_price": 150000}))]}),
        )
        .headers(&admin_headers)
        .send();
    assert!(res.status == 422 && res.detail().contains("minimum selling price"));
}

/// Python's `round()` to an integer (half to even).
fn py_round(x: f64) -> f64 {
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        x.round()
    }
}

#[test]
fn test_spt_correction_analysis_uses_borehole() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let report = json!({"BoreholeID": "BH-S1", "ProjectName": "Proyek SPT", "SiteName": "A", "StartDate": "2026-10-01",
        "EndDate": "2026-10-02", "DrillingMethod": "Coring + SPT", "FinalDepth_m": "30", "Contractor": "X",
        "Latitude": "-6.3", "Longitude": "106.9", "GroundwaterEncountered": "true", "GroundwaterDepth_m": "2"});
    assert_eq!(
        app.post("/api/reports")
            .json(report)
            .headers(&admin_headers)
            .send()
            .status,
        201
    );
    let details = json!({"layers": [{"top": 0, "base": 6, "uscs": "CH", "description": "Lempung"},
                                     {"top": 6, "base": 30, "uscs": "SM", "description": "Pasir"}],
        "spt": [{"depth": 3, "seat": 2, "inc1": 3, "inc2": 4}, {"depth": 10, "seat": 8, "inc1": 10, "inc2": 12},
                {"depth": 27, "seat": 20, "inc1": 50, "penetration_mm": 100}], "core": [], "photos": [], "samples": []});
    assert_eq!(
        app.put("/api/details/BH-S1")
            .json(details)
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    let res = run_analysis(
        &app,
        json!({"type": "spt_correction", "inputs": {
            "borehole_id": "BH-S1", "energy_ratio": "72", "borehole_diameter_mm": "100", "rod_extra_m": "1.5",
            "sampler_liners": "no"}}),
        &admin_headers,
    );
    assert_eq!(res.status, 200, "{}", res.text());
    let rows = res.json()["tables"][0]["rows"].clone();
    let kinds: Vec<String> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| str_of(&r[5]))
        .collect();
    assert_eq!(kinds, ["Clay", "Sand", "Sand"]);
    assert!(rows[0][16].is_null() && !rows[1][16].is_null()); // (N1)60 only for sand
    assert!((num(&rows[0][15]) - 7.0 * 1.2 * 1.0 * 1.2 * 0.85).abs() < 0.01); // N60 = N·CE·CB·CS·CR, rod 4.5 m
    assert!(rows[2][4] == "Refusal" && (num(&rows[2][3]) - 150.0).abs() < 1e-6);
}

#[test]
fn test_wide_tables_name_their_key_columns() {
    let _app = TestApp::new();
    let sheet = sheets::get("field", "spt_corrected").expect("worksheet field/spt_corrected");
    let example = sheet.example.as_object().cloned().unwrap_or_default();
    let out = sheets::calculate("field", "spt_corrected", &example)
        .expect("calculates")
        .expect("has a calculation");
    let tbl = &out["tables"][0];
    let keys: Vec<String> = tbl["key"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| str_of(&tbl["columns"][i.as_u64().unwrap() as usize]))
        .collect();
    assert_eq!(
        keys,
        [
            "Depth (m)",
            "N (300 mm)",
            "N60",
            "N corrected",
            "Consistency / density"
        ]
    );
    assert_eq!(
        tbl["columns"][tbl["note"].as_u64().unwrap() as usize],
        "Remark"
    );
    // `table("T", ["A"], [[1]], key=["B"])` raises ValueError in Python: a programming error,
    // a panic in Rust (unit test `calcbase::tests::table_key_must_name_a_column`).
}
