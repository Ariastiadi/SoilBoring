//! Port of `backend/tests/test_erp_lab.py`: laboratory quality controls after ISO/IEC 17025:2017:
//! sample receipt and chain of custody (7.4), calibration of the equipment used on the test date
//! (6.4), review and authorisation of results (7.8.1.1), nonconforming work and corrective action
//! (7.10, 8.7). Expected values worked out by hand.
//!
//! `test_calibration_on_a_date` calls `erp_lab.calibration_on` directly; it is the unit test
//! `erp_lab::tests::calibration_on_a_date` in `src/erp_lab.rs`.

use serde_json::{json, Value};

use crate::common::*;

/// `_h(client, email, role)`
fn h(app: &TestApp, email: &str, role: &str) -> Headers {
    let (e, p) = app.make_user(email, DEFAULT_PASSWORD, role);
    app.login_headers(&e, &p)
}

/// `_post(client, entity, data, headers, status=201)`
fn post(app: &TestApp, entity: &str, data: Value, headers: &Headers) -> Value {
    let res = app
        .post(&format!("/api/records/{entity}"))
        .json(data)
        .headers(headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    res.json()
}

/// `_put(client, entity, record, changes, headers, status=200)`
fn put(app: &TestApp, entity: &str, record: &Value, changes: Value, headers: &Headers) -> Value {
    let mut body = record.clone();
    if let Value::Object(map) = &mut body {
        for k in ["id", "created_at", "created_by", "updated_at", "updated_by"] {
            map.shift_remove(k);
        }
    }
    merge(&mut body, changes);
    let res = app
        .put(&format!("/api/records/{entity}/{}", str_of(&record["id"])))
        .json(body)
        .headers(headers)
        .send();
    assert_eq!(res.status, 200, "{}", res.text());
    res.json()
}

fn status_of(app: &TestApp, entity: &str, data: Value, headers: &Headers) -> u16 {
    app.post(&format!("/api/records/{entity}"))
        .json(data)
        .headers(headers)
        .send()
        .status
}

fn texts(warnings: &Value) -> Vec<String> {
    pluck(warnings, "text")
}

fn receipt() -> Value {
    json!({"received_on": "2026-10-01", "borehole_id": "BH-1", "sample_ref": "UDS-1", "depth_top": 2.0, "depth_base": 2.5,
           "sample_type": "uds", "condition": "as_specified", "storage_location": "Rak B-3"})
}

// --------------------------------------------------------------------------- sample receipt and chain of custody (7.4)

#[test]
fn test_sample_receipt_deviation_custody_retention() {
    let app = TestApp::new();
    let _admin_headers = app.admin_headers();
    let lab = h(&app, "lab1@example.com", "lab");
    let receipt = receipt();
    // A deviation must be described.
    assert_eq!(
        status_of(
            &app,
            "sample_receipts",
            merged(&receipt, json!({"condition": "deviation"})),
            &lab
        ),
        422
    );
    let r = post(
        &app,
        "sample_receipts",
        merged(
            &receipt,
            json!({"condition": "deviation", "deviations": ["disturbed", "moisture_loss"],
                   "custody": [{"date": "2026-10-03", "from_person": "Penerima", "to_person": "Teknisi A",
                                "purpose": "testing", "location": "Ruang uji"},
                               {"date": "2026-10-02", "from_person": "Sopir", "to_person": "Penerima",
                                "purpose": "storage", "location": "Rak B-3"}]}),
        ),
        &lab,
    );
    assert!(str_of(&r["number"]).starts_with("SR-") && r["receipt_status"] == "on_hold");
    // Customer not consulted and no decision yet (7.4.3).
    assert_eq!(
        texts(&r["warnings"]),
        vec![
            "Consult the customer before testing and record the outcome (ISO/IEC 17025 7.4.3)",
            "Record the decision: test, test with a disclaimer in the report, do not test, or return"
        ]
    );
    // Custody rows sorted by date; the last row says who holds it now and where.
    assert_eq!(
        pluck(&r["custody"], "date"),
        vec!["2026-10-02", "2026-10-03"]
    );
    assert!(r["current_holder"] == "Teknisi A" && r["current_location"] == "Ruang uji");
    // The same sample cannot be received twice; custody before receipt and disposal without a method are refused.
    assert_eq!(
        status_of(
            &app,
            "sample_receipts",
            merged(&receipt, json!({"sample_ref": "uds-1"})),
            &lab
        ),
        409
    );
    let other = merged(&receipt, json!({"sample_ref": "UDS-2"}));
    assert_eq!(
        status_of(
            &app,
            "sample_receipts",
            merged(
                &other,
                json!({"custody": [{"date": "2026-09-30", "from_person": "A", "to_person": "B"}]})
            ),
            &lab
        ),
        422
    );
    assert_eq!(
        status_of(
            &app,
            "sample_receipts",
            merged(&other, json!({"disposed_on": "2026-10-20"})),
            &lab
        ),
        422
    );
    assert_eq!(
        status_of(
            &app,
            "sample_receipts",
            merged(&other, json!({"decision": "test_with_disclaimer"})),
            &lab
        ),
        422
    );
    // Retention ended (kept until 5 Oct 2026, today is later) and not disposed: flagged; once returned, the status says so.
    let kept = post(
        &app,
        "sample_receipts",
        merged(&other, json!({"retain_until": "2026-10-05"})),
        &lab,
    );
    assert!(texts(&kept["warnings"])
        .iter()
        .any(|t| t.starts_with("The retention period ended")));
    let gone = put(
        &app,
        "sample_receipts",
        &kept,
        json!({"disposed_on": "2026-10-10", "disposal_method": "returned"}),
        &lab,
    );
    assert!(gone["receipt_status"] == "returned");
    assert_py_eq!(gone["days_in_store"], json!(9));
    assert_py_eq!(gone["warning_count"], json!(0));

    // The customer asks for testing with a disclaimer: the lab test is linked and carries the disclaimer.
    let r = put(
        &app,
        "sample_receipts",
        &r,
        json!({"customer_consulted_on": "2026-10-02", "decision": "test_with_disclaimer",
               "customer_instruction": "Tetap diuji"}),
        &lab,
    );
    assert!(r["receipt_status"] == "in_store");
    assert_py_eq!(r["warning_count"], json!(0));
    let t = post(
        &app,
        "lab_tests",
        json!({"borehole_id": "bh-1", "sample_ref": "UDS-1", "depth_top": 2, "test_type": "moisture",
               "status": "requested"}),
        &lab,
    );
    assert!(t["receipt_id"] == r["id"] && t["received"] == "2026-10-01");
    let disclaimer = str_of(&t["report_disclaimer"]);
    assert!(disclaimer.contains("Sample disturbed") && disclaimer.contains("Moisture loss"));
    // A sample the customer said not to test is flagged once testing starts.
    let _r = put(
        &app,
        "sample_receipts",
        &r,
        json!({"decision": "do_not_test"}),
        &lab,
    );
    let t = put(&app, "lab_tests", &t, json!({"status": "testing"}), &lab);
    assert!(texts(&t["warnings"])
        .contains(&"The sample receipt says this sample must not be tested".to_string()));
}

// --------------------------------------------------------------------------- calibration of the equipment used (6.4, 6.5)

#[test]
fn test_lab_test_equipment_check_and_failed_calibration() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let lab = h(&app, "lab2@example.com", "lab");
    let eq = post(
        &app,
        "equipment",
        json!({"code": "LB-01", "name": "Timbangan digital", "category": "lab", "status": "available",
               "calibration_months": 12, "last_calibration": "2025-06-01"}),
        &admin_headers,
    );
    let base = json!({"borehole_id": "BH-2", "depth_top": 3, "test_type": "moisture", "status": "testing",
                      "equipment_used": [{"equipment_id": eq["id"]}]});
    // Tested 15 Jul 2026: the calibration ran out on 1 Jun 2026.
    let t1 = post(
        &app,
        "lab_tests",
        merged(&base, json!({"sample_ref": "D-1", "tested": "2026-07-15"})),
        &lab,
    );
    assert!(
        t1["calibration_check"][0]["status"] == "overdue"
            && t1["warnings"][0]["vars"]["due"] == "2026-06-01"
    );
    post(
        &app,
        "lab_tests",
        merged(&base, json!({"sample_ref": "D-2", "tested": "2026-03-01"})),
        &lab,
    );
    // before 1 Jun 2025: not counted
    post(
        &app,
        "lab_tests",
        merged(&base, json!({"sample_ref": "D-3", "tested": "2025-05-20"})),
        &lab,
    );
    // A failed calibration on 1 Jul 2026 lists the tests between the last good calibration (1 Jun 2025) and the failure:
    // D-2 (1 Mar 2026) only; D-3 is before 1 Jun 2025 and D-1 (15 Jul) after the failure.
    let wo = post(
        &app,
        "work_orders",
        json!({"equipment_id": eq["id"], "type": "calibration", "status": "completed", "date": "2026-07-01",
               "completed_date": "2026-07-01", "calibration_result": "fail", "certificate_no": "K-9",
               "description": "Kalibrasi tahunan"}),
        &admin_headers,
    );
    let hit = wo["warnings"]
        .as_array()
        .and_then(|ws| {
            ws.iter()
                .find(|w| str_of(&w["text"]).contains("laboratory tests used this equipment"))
        })
        .cloned()
        .expect("warning about the tests");
    assert_py_eq!(hit["vars"], json!({"n": 1, "since": "2025-06-01"}));
    // The test on 15 Jul is now on equipment whose last calibration failed.
    let t1 = put(&app, "lab_tests", &t1, json!({}), &lab);
    assert_eq!(t1["calibration_check"][0]["status"], "failed");
    assert!(texts(&t1["warnings"])
        .iter()
        .any(|t| t.contains("must not be used")));
    let res = app
        .get("/api/erp/ops/lab/calibration?on=2026-07-15")
        .headers(&lab)
        .send()
        .json();
    let pairs: Vec<(String, String)> = res
        .as_array()
        .map(|rs| {
            rs.iter()
                .map(|r| (str_of(&r["code"]), str_of(&r["status"])))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(pairs, vec![("LB-01".to_string(), "failed".to_string())]);
}

// --------------------------------------------------------------------------- review and authorisation of results (7.8.1.1, 7.5)

#[test]
fn test_results_authorisation_rules() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let tech = h(&app, "tech@example.com", "lab");
    let head = h(&app, "head@example.com", "manager");
    let staff = h(&app, "staff3@example.com", "general");
    let body = json!({"borehole_id": "BH-3", "sample_ref": "UDS-3", "depth_top": 4, "test_type": "atterberg", "status": "done",
                      "tested": "2026-10-20", "results": {"ll": 40, "pl": 20}});
    let t = post(&app, "lab_tests", body.clone(), &tech);
    assert!(t["result_status"] == "awaiting" && t["results_entered_by"] == "tech@example.com");
    assert_eq!(
        texts(&t["warnings"]),
        vec!["Results are not yet reviewed and authorised (ISO/IEC 17025 7.8.1.1)"]
    );
    // The person who entered the results cannot authorise them; someone else in the lab or a manager can.
    let url = format!("/api/records/lab_tests/{}", str_of(&t["id"]));
    assert_eq!(
        app.put(&url)
            .json(merged(&body, json!({"authorised": true})))
            .headers(&tech)
            .send()
            .status,
        422
    );
    let t = put(&app, "lab_tests", &t, json!({"authorised": true}), &head);
    assert!(t["result_status"] == "authorised" && t["authorised_by"] == "head@example.com");
    assert_py_eq!(t["warning_count"], json!(0));
    let today = soilboring_server::erp_ops::today()
        .format("%Y-%m-%d")
        .to_string();
    assert_eq!(str_of(&t["authorised_at"]), today);
    // Saved again unchanged: the authorisation stays.
    let t = put(&app, "lab_tests", &t, json!({}), &tech);
    assert!(t["authorised"] == true && t["authorised_by"] == "head@example.com");
    // Results changed afterwards: authorisation cleared, to be authorised again.
    let t = put(
        &app,
        "lab_tests",
        &t,
        json!({"results": {"ll": 42, "pl": 20}}),
        &tech,
    );
    assert!(
        t["authorised"] != true && t["authorised_by"] == "" && t["result_status"] == "awaiting"
    );
    assert!(str_of(&t["warnings"][0]["text"])
        .starts_with("The results changed after they were authorised"));
    // Only done tests can be authorised; field staff cannot authorise.
    assert_eq!(
        app.put(&url)
            .json(merged(
                &body,
                json!({"status": "testing", "authorised": true})
            ))
            .headers(&head)
            .send()
            .status,
        422
    );
    let own = post(
        &app,
        "lab_tests",
        merged(&body, json!({"sample_ref": "UDS-4"})),
        &staff,
    );
    assert_eq!(
        app.put(&format!("/api/records/lab_tests/{}", str_of(&own["id"])))
            .json(merged(
                &body,
                json!({"sample_ref": "UDS-4", "authorised": true})
            ))
            .headers(&staff)
            .send()
            .status,
        422
    );
    // With "refuse" in the operations settings a test cannot be marked done without authorisation.
    post(
        &app,
        "ops_settings",
        json!({"lab_authorisation": "require"}),
        &admin_headers,
    );
    let res = app
        .post("/api/records/lab_tests")
        .json(merged(&body, json!({"sample_ref": "UDS-5"})))
        .headers(&tech)
        .send();
    assert!(res.status == 422 && res.detail().contains("7.8.1.1"));
    assert_eq!(
        status_of(
            &app,
            "lab_tests",
            merged(&body, json!({"sample_ref": "UDS-5", "status": "testing"})),
            &tech
        ),
        201
    );
}

// --------------------------------------------------------------------------- nonconforming work and corrective action (7.10, 8.7)

#[test]
fn test_nonconformity_register_steps_and_closure() {
    let app = TestApp::new();
    let _admin_headers = app.admin_headers();
    let lab = h(&app, "lab4@example.com", "lab");
    let head = h(&app, "head4@example.com", "manager");
    let nc = post(
        &app,
        "nonconformities",
        json!({"date": "2026-10-10", "source": "equipment", "description": "Timbangan gagal kalibrasi",
               "work_halted": true}),
        &lab,
    );
    assert!(nc["number"] == "NC-2026-001" && nc["stage"] == "open");
    // Impact, decision, customer, halted work without resumption, corrective action decision: five open points.
    assert_py_eq!(nc["warning_count"], json!(5));
    let full = json!({"impact": "Dua uji kadar air diulang", "decision": "repeat", "customer_action": "notified",
                      "correction": "Timbangan dikarantina", "resumption_authorised_by": "head4@example.com",
                      "resumed_on": "2026-10-12", "corrective_action_needed": "yes",
                      "root_cause": "Interval kalibrasi terlalu panjang",
                      "corrective_action": "Interval 6 bulan dan cek antara bulanan",
                      "action_due": "2026-10-20", "action_done_on": "2026-10-18"});
    let nc = put(&app, "nonconformities", &nc, full.clone(), &lab);
    assert_eq!(nc["stage"], "verification");
    assert_eq!(
        texts(&nc["warnings"]),
        vec!["Review whether the corrective action was effective (8.7.1 d)"]
    );
    // Closing before the effectiveness review is refused; then only a manager or administrator may close.
    let url = format!("/api/records/nonconformities/{}", str_of(&nc["id"]));
    let res = app
        .put(&url)
        .json(merged(
            &full,
            json!({"date": "2026-10-10", "source": "equipment", "description": "x", "closed_on": "2026-10-25"}),
        ))
        .headers(&head)
        .send();
    assert!(res.status == 422 && res.detail().starts_with("Before closing"));
    let done = merged(
        &full,
        json!({"effective": "yes", "effectiveness_on": "2026-10-24", "closed_on": "2026-10-25"}),
    );
    assert_eq!(
        app.put(&url)
            .json(merged(
                &done,
                json!({"date": "2026-10-10", "source": "equipment", "description": "x"})
            ))
            .headers(&lab)
            .send()
            .status,
        422
    );
    let nc = put(&app, "nonconformities", &nc, done, &head);
    assert!(nc["stage"] == "closed" && nc["closed_by"] == "head4@example.com");
    assert_py_eq!(nc["warning_count"], json!(0));
    // Dates before the date found are refused.
    assert_eq!(
        status_of(
            &app,
            "nonconformities",
            json!({"date": "2026-10-10", "source": "other", "description": "y",
                   "action_done_on": "2026-10-01"}),
            &lab
        ),
        422
    );
}

#[test]
fn test_laboratory_overview() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    post(
        &app,
        "lab_tests",
        json!({"borehole_id": "BH-9", "sample_ref": "U-9", "depth_top": 1, "test_type": "moisture", "status": "done",
               "tested": "2026-10-01", "results": {"w": 30}}),
        &admin_headers,
    );
    post(
        &app,
        "nonconformities",
        json!({"date": "2026-10-01", "source": "report", "description": "Salah ketik",
               "corrective_action_needed": "yes", "action_due": "2026-10-05"}),
        &admin_headers,
    );
    let lab = app
        .get("/api/erp/ops/overview")
        .headers(&admin_headers)
        .send()
        .json()["laboratory"]
        .clone();
    assert_py_eq!(lab["awaiting_authorisation"], json!(1));
    assert_py_eq!(lab["nonconformities_open"], json!(1));
    assert_py_eq!(lab["corrective_actions_overdue"], json!(1));
}
