//! Port of `backend/tests/test_erp_ops.py`: operations ERP: equipment register, mobilisation,
//! maintenance work orders, vendors, procurement card and purchase orders, fixed asset
//! depreciation (PMK 72/2023, PSAK 216) and performance cards. Expected values are worked out by
//! hand in the comments.
//!
//! The pure calculations of that file (`test_add_months_clamps_to_month_end`,
//! `test_tax_straight_line_group2_full_month_convention`,
//! `test_tax_declining_balance_group1_writes_off_rest_at_end_of_life`,
//! `test_book_double_declining_stops_at_residual`, `test_kpi_achievement_and_rating`,
//! `test_required_quotes_thresholds`) are unit tests in `src/erp_ops.rs`.

use std::collections::{BTreeSet, HashMap};

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value};
use soilboring_server::erp_ops;

use crate::common::*;

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("date")
}

/// `TODAY = date(2026, 10, 26)`
fn today() -> NaiveDate {
    day(2026, 10, 26)
}

/// `_h(client, email, role)`
fn h(app: &TestApp, email: &str, role: &str) -> Headers {
    let (email, password) = app.make_user(email, DEFAULT_PASSWORD, role);
    app.login_headers(&email, &password)
}

/// `_post(client, entity, data, headers)` (201 expected)
fn post(app: &TestApp, entity: &str, data: Value, headers: &Headers) -> Value {
    let res = app
        .post(&format!("/api/records/{entity}"))
        .json(data)
        .headers(headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    res.json()
}

/// `client.post(f"/api/records/{entity}", json=data, headers=headers).status_code`
fn post_code(app: &TestApp, entity: &str, data: Value, headers: &Headers) -> u16 {
    app.post(&format!("/api/records/{entity}"))
        .json(data)
        .headers(headers)
        .send()
        .status
}

/// `_project(client, headers)`
fn project(app: &TestApp, headers: &Headers) -> Value {
    let c = post(
        app,
        "clients",
        json!({"name": "Klien Ops", "type": "private"}),
        headers,
    );
    post(
        app,
        "projects",
        json!({"code": "OPS-1", "name": "Proyek Ops", "client_id": c["id"], "status": "ongoing"}),
        headers,
    )
}

/// `{b["code"]: b for b in erp_ops.equipment_board(TODAY)}`
fn board(today: NaiveDate) -> HashMap<String, Value> {
    erp_ops::equipment_board(Some(today))
        .unwrap_or_else(|e| panic!("equipment_board: {}", e.detail_text()))
        .into_iter()
        .map(|b| (str_of(&b["code"]), Value::Object(b)))
        .collect()
}

/// `{v["label"]: v["value"] for v in values}`
fn values(list: &Value) -> HashMap<String, Value> {
    list.as_array()
        .map(|a| {
            a.iter()
                .map(|v| (str_of(&v["label"]), v["value"].clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// `{k: record[k] for k in keys}`
fn pick(record: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for k in keys {
        out.insert((*k).to_string(), record[*k].clone());
    }
    Value::Object(out)
}

fn texts(warnings: &Value) -> Vec<String> {
    pluck(warnings, "text")
}

/// `{s["id"]: s for s in ...}[id]`
fn by_id(list: &Value, id: &Value) -> Value {
    list.as_array()
        .and_then(|a| a.iter().find(|s| s["id"] == *id))
        .cloned()
        .unwrap_or_else(|| panic!("{id} not in {list}"))
}

// --------------------------------------------------------------------------- fixed asset card

#[test]
fn test_fixed_asset_disposal_gain_and_validation() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    // Rp 400 jt, group 2 straight line, acquired 15 Oct 2024, sold 10 Mar 2026 for Rp 350 jt.
    // Depreciation to end of March 2026 = 18 months x 4,166,666.67 = 75 jt; book value 325 jt; gain 25 jt.
    let a = post(
        &app,
        "fixed_assets",
        json!({"code": "FA-001", "name": "Drill rig", "category": "drilling", "acquisition_date": "2024-10-15",
               "cost": 400_000_000, "tax_group": "g2", "tax_method": "straight_line", "book_method": "same_as_tax",
               "disposal_date": "2026-03-10", "disposal_type": "sale", "disposal_proceeds": 350_000_000}),
        &admin_headers,
    );
    assert!(a["asset_status"] == "disposed" && a["as_of"] == "2026-03-10");
    assert!(num(&a["accumulated_tax"]) == 75_000_000.0 && num(&a["tax_value"]) == 325_000_000.0);
    assert!(
        num(&a["book_value"]) == 325_000_000.0
            && num(&a["gain_loss_book"]) == 25_000_000.0
            && num(&a["gain_loss_tax"]) == 25_000_000.0
    );
    assert!(num(&a["tax_life_years"]) == 8.0 && num(&a["tax_rate_pct"]) == 12.5);
    let book = &a["schedule"]["tables"][0];
    let years: Vec<Value> = book["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0].clone())
        .collect();
    assert_eq!(years, [json!("2024"), json!("2025"), json!("2026")]);
    assert_eq!(num(&book["rows"][2][3]), 12_500_000.0);
    assert!(a["schedule"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| str_of(n).contains("PMK 72 Tahun 2023")));
    // A building cannot use declining balance; codes are unique; residual not above cost.
    let bad = json!({"code": "FA-002", "name": "Gedung", "category": "building_permanent", "acquisition_date": "2024-01-01",
                     "cost": 1_000_000_000, "tax_group": "building_permanent", "tax_method": "declining",
                     "book_method": "same_as_tax"});
    assert_eq!(
        post_code(&app, "fixed_assets", bad.clone(), &admin_headers),
        422
    );
    assert_eq!(
        post_code(
            &app,
            "fixed_assets",
            merged(
                &bad,
                json!({"tax_method": "straight_line", "code": "fa-001"})
            ),
            &admin_headers
        ),
        409
    );
    assert_eq!(
        post_code(
            &app,
            "fixed_assets",
            merged(
                &bad,
                json!({"tax_method": "straight_line", "residual_value": 2_000_000_000_i64})
            ),
            &admin_headers
        ),
        422
    );
    // Live schedule as of a chosen date: 1 Jan 2025 -> Oct-Dec 2024 + Jan 2025 = 4 months = 16,666,667; not yet disposed.
    let live = app
        .get(&format!(
            "/api/erp/ops/assets/{}/schedule?as_of=2025-01-01",
            str_of(&a["id"])
        ))
        .headers(&admin_headers)
        .send()
        .json();
    let vals = values(&live["values"]);
    assert_eq!(num(&vals["Accumulated depreciation (tax)"]), 16_666_667.0);
    assert!(!vals.contains_key("Gain / loss on disposal (books)"));
    // Land is not depreciated.
    let land = post(
        &app,
        "fixed_assets",
        json!({"code": "FA-003", "name": "Tanah", "category": "land", "acquisition_date": "2020-05-01",
               "cost": 900_000_000, "tax_group": "none", "tax_method": "straight_line", "book_method": "same_as_tax"}),
        &admin_headers,
    );
    assert!(land["asset_status"] == "not_depreciated" && num(&land["book_value"]) == 900_000_000.0);
}

#[test]
fn test_fixed_assets_hidden_from_field_staff() {
    let app = TestApp::new();
    let _admin_headers = app.admin_headers();
    let staff = h(&app, "staff@example.com", "general");
    assert_eq!(
        app.get("/api/records/fixed_assets")
            .headers(&staff)
            .send()
            .status,
        403
    );
}

// --------------------------------------------------------------------------- equipment, work orders, mobilisation

#[test]
fn test_equipment_due_dates_from_card_and_work_orders() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let eq = post(
        &app,
        "equipment",
        json!({"code": "DR-01", "name": "Mesin bor", "category": "drill_rig", "status": "available",
               "calibration_months": 12, "last_calibration": "2025-09-01",
               "service_days": 90, "service_hours": 250, "last_service_date": "2026-08-01",
               "last_service_hours": 1000, "hour_meter": 1240}),
        &admin_headers,
    );
    // Calibration 1 Sep 2025 + 12 months = 1 Sep 2026; service 1 Aug + 90 days = 30 Oct 2026, or at 1000 + 250 = 1250 h.
    assert!(
        eq["next_calibration_due"] == "2026-09-01"
            && eq["next_service_due"] == "2026-10-30"
            && num(&eq["next_service_hours"]) == 1250.0
    );
    assert_eq!(
        post_code(
            &app,
            "equipment",
            json!({"code": "dr-01", "name": "Dup", "category": "pump", "status": "available"}),
            &admin_headers
        ),
        409
    );
    let b = board(today());
    assert_eq!(b["DR-01"]["calibration_status"], "overdue");
    assert_eq!(b["DR-01"]["service_status"], "due_soon"); // 4 days and 10 h left, inside the 30 days / 50 h warning
    let due = erp_ops::maintenance_due(Some(today())).expect("maintenance_due");
    let kinds: Vec<(String, String)> = due["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (str_of(&i["kind"]), str_of(&i["status"])))
        .collect();
    assert_eq!(
        kinds,
        [
            ("calibration".to_string(), "overdue".to_string()),
            ("service".to_string(), "due_soon".to_string())
        ]
    );
    assert_eq!(due["summary"], "Overdue = 1; Due soon = 1");

    // A completed preventive work order at 1255 h on 20 Oct resets the service: next 18 Jan 2027 or 1505 h.
    let wo = post(
        &app,
        "work_orders",
        json!({"equipment_id": eq["id"], "type": "preventive", "status": "completed", "date": "2026-10-19",
               "start_date": "2026-10-19", "completed_date": "2026-10-20", "hour_meter": 1255,
               "description": "Servis 250 jam", "parts": [{"part": "Filter oli", "qty": 2, "unit_cost": 150_000}],
               "labour_cost": 300_000}),
        &admin_headers,
    );
    assert!(
        wo["number"] == "WO-2026-001"
            && num(&wo["parts_cost"]) == 300_000.0
            && num(&wo["total_cost"]) == 600_000.0
            && num(&wo["downtime"]) == 1.0
    );
    // A completed calibration on 1 Oct 2026: next due 1 Oct 2027 on the work order and the board.
    let cal = post(
        &app,
        "work_orders",
        json!({"equipment_id": eq["id"], "type": "calibration", "status": "completed", "date": "2026-10-01",
               "completed_date": "2026-10-01", "description": "Kalibrasi", "calibration_result": "pass",
               "certificate_no": "CAL-77", "downtime_days": 0}),
        &admin_headers,
    );
    assert!(
        cal["next_calibration_due"] == "2027-10-01"
            && num(&cal["warning_count"]) == 0.0
            && num(&cal["downtime"]) == 0.0
    );
    let b = board(today())["DR-01"].clone();
    assert!(
        b["next_service_due"] == "2027-01-18"
            && num(&b["next_service_hours"]) == 1505.0
            && num(&b["hours_now"]) == 1255.0
    );
    assert!(
        b["service_status"] == "ok"
            && b["calibration_status"] == "ok"
            && b["next_calibration_due"] == "2027-10-01"
    );
    // Completed without a date, and completion before start, are refused.
    let base = json!({"equipment_id": eq["id"], "type": "corrective", "date": "2026-10-21", "description": "Bocor hidrolik"});
    assert_eq!(
        post_code(
            &app,
            "work_orders",
            merged(&base, json!({"status": "completed"})),
            &admin_headers
        ),
        422
    );
    assert_eq!(
        post_code(
            &app,
            "work_orders",
            merged(
                &base,
                json!({"status": "completed", "start_date": "2026-10-22", "completed_date": "2026-10-21"})
            ),
            &admin_headers
        ),
        422
    );
    // Above the approval limit (Rp 25 jt) without a procurement card: 2 x 10 jt + 6 jt = 26 jt -> warning.
    let big = post(
        &app,
        "work_orders",
        merged(
            &base,
            json!({"status": "open", "parts": [{"part": "Pompa hidrolik", "qty": 2, "unit_cost": 10_000_000}],
                   "labour_cost": 6_000_000}),
        ),
        &admin_headers,
    );
    assert!(num(&big["total_cost"]) == 26_000_000.0 && num(&big["warning_count"]) == 1.0);
    assert!(
        num(&big["warnings"][0]["vars"]["limit"]) == 25_000_000.0
            && big["warnings"][0]["money"] == json!(["limit"])
    );
}

#[test]
fn test_mobilisation_status_conflicts_and_costs() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let p = project(&app, &admin_headers);
    let rig = post(
        &app,
        "equipment",
        json!({"code": "DR-02", "name": "Mesin bor 2", "category": "drill_rig", "status": "available",
               "location": "Gudang"}),
        &admin_headers,
    );
    let cpt = post(
        &app,
        "equipment",
        json!({"code": "SD-01", "name": "Sondir 2,5 t", "category": "cpt_rig", "status": "broken"}),
        &admin_headers,
    );
    let old = post(
        &app,
        "equipment",
        json!({"code": "PM-09", "name": "Pompa lama", "category": "pump", "status": "disposed"}),
        &admin_headers,
    );
    let m = post(
        &app,
        "mobilisations",
        json!({"date": "2026-10-01", "project_id": p["id"], "status": "on_site", "to_location": "Site A",
               "planned_mob_date": "2026-10-05", "actual_mob_date": "2026-10-06", "planned_demob_date": "2026-11-04",
               "equipment": [{"equipment_id": rig["id"]}, {"equipment_id": cpt["id"]}],
               "crew": [{"name": "Driller 1", "role": "driller"}],
               "mob_cost": 7_500_000, "demob_cost": 7_000_000, "other_cost": 1_250_000}),
        &admin_headers,
    );
    // Planned 5 Oct to 4 Nov = 31 days; total cost 7.5 + 7 + 1.25 = 15.75 jt; the broken CPT rig is warned about.
    assert!(
        m["number"] == "MOB-2026-001"
            && num(&m["total_cost"]) == 15_750_000.0
            && num(&m["planned_days"]) == 31.0
            && num(&m["equipment_count"]) == 2.0
    );
    assert_eq!(num(&m["warning_count"]), 1.0);
    let b = board(today());
    assert!(b["DR-02"]["status"] == "mobilised" && b["DR-02"]["manual_status"] == "available");
    assert!(
        b["DR-02"]["location"] == "Site A"
            && b["DR-02"]["mobilisation"]["number"] == "MOB-2026-001"
    );
    assert!(
        b["SD-01"]["status"] == "broken"
            && b["SD-01"]["note"] == "Listed on an active mobilisation"
    );
    // The same rig booked on an overlapping planned mobilisation is warned about; disposed equipment is refused.
    let m2 = post(
        &app,
        "mobilisations",
        json!({"date": "2026-10-20", "project_id": p["id"], "status": "planned", "to_location": "Site B",
               "planned_mob_date": "2026-11-01", "planned_demob_date": "2026-11-20",
               "equipment": [{"equipment_id": rig["id"]}]}),
        &admin_headers,
    );
    assert!(
        num(&m2["warning_count"]) == 1.0 && m2["warnings"][0]["vars"]["number"] == "MOB-2026-001"
    );
    assert_eq!(
        post_code(
            &app,
            "mobilisations",
            json!({"date": "2026-10-20", "project_id": p["id"], "status": "planned", "to_location": "X",
                   "equipment": [{"equipment_id": old["id"]}]}),
            &admin_headers
        ),
        422
    );
    assert_eq!(
        post_code(
            &app,
            "mobilisations",
            json!({"date": "2026-10-20", "project_id": p["id"], "status": "planned", "to_location": "X",
                   "planned_mob_date": "2026-11-02", "planned_demob_date": "2026-11-01"}),
            &admin_headers
        ),
        422
    );
    // Back at base: no longer mobilised.
    let body = merged(
        &pick(
            &m,
            &[
                "date",
                "project_id",
                "to_location",
                "planned_mob_date",
                "actual_mob_date",
                "planned_demob_date",
                "equipment",
            ],
        ),
        json!({"status": "returned", "actual_demob_date": "2026-11-03"}),
    );
    let put = app
        .put(&format!("/api/records/mobilisations/{}", str_of(&m["id"])))
        .json(body)
        .headers(&admin_headers)
        .send();
    assert!(put.status == 200 && num(&put.json()["actual_days"]) == 29.0); // 6 Oct to 3 Nov
    assert_eq!(board(today())["DR-02"]["status"], "available");
    // Mobilisation costs are private: field staff do not see them.
    let staff = h(&app, "field@example.com", "general");
    let row = app
        .get(&format!("/api/records/mobilisations/{}", str_of(&m["id"])))
        .headers(&staff)
        .send()
        .json();
    assert!(row.get("total_cost").is_none() && row.get("mob_cost").is_none());
}

#[test]
fn test_vendor_names_unique_and_bank_private() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    post(
        &app,
        "vendors",
        json!({"name": "CV Suku Cadang", "category": "parts", "npwp": "01.234.567.8-901.000", "bank_account": "123"}),
        &admin_headers,
    );
    assert_eq!(
        post_code(
            &app,
            "vendors",
            json!({"name": "cv suku cadang", "category": "parts"}),
            &admin_headers
        ),
        409
    );
    let staff = h(&app, "field2@example.com", "general");
    let row = app
        .get("/api/records/vendors")
        .headers(&staff)
        .send()
        .json()[0]
        .clone();
    assert!(
        row["name"] == "CV Suku Cadang"
            && row.get("npwp").is_none()
            && row.get("bank_account").is_none()
    );
}

// --------------------------------------------------------------------------- procurement card and purchase orders

#[test]
fn test_procurement_quote_rules_budget_and_numbering() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let v1 = post(
        &app,
        "vendors",
        json!({"name": "Vendor A", "category": "parts"}),
        &admin_headers,
    );
    let v2 = post(
        &app,
        "vendors",
        json!({"name": "Vendor B", "category": "parts"}),
        &admin_headers,
    );
    // Estimated 2 x 30 jt = 60 jt -> three quotations needed (from 50 jt). Two received; the chosen one (58 jt)
    // is not the lowest (55 jt) and has no reason; 58 jt is 1 jt above the 57 jt budget; no conflict-of-interest declaration.
    let pr = post(
        &app,
        "procurements",
        json!({"date": "2026-10-10", "title": "Pompa lumpur", "cost_centre": "workshop", "budget": 57_000_000,
               "items": [{"description": "Pompa lumpur 3 inch", "qty": 2, "est_price": 30_000_000}],
               "quotations": [{"vendor_id": v1["id"], "amount": 58_000_000, "chosen": true},
                              {"vendor_id": v2["id"], "amount": 55_000_000}]}),
        &admin_headers,
    );
    assert!(pr["number"] == "PR-2026-001" && pr["wf_status"] == "draft");
    assert!(
        num(&pr["est_total"]) == 60_000_000.0
            && num(&pr["quote_count"]) == 2.0
            && num(&pr["required_quotes"]) == 3.0
    );
    assert!(
        num(&pr["lowest_amount"]) == 55_000_000.0
            && pr["chosen_vendor"] == "Vendor A"
            && num(&pr["approved_amount"]) == 58_000_000.0
    );
    let t = texts(&pr["warnings"]);
    assert!(t.len() == 4 && t.iter().any(|x| x.starts_with("{needed} quotations")));
    assert!(t.contains(
        &"Record the conflict-of-interest declaration of the people choosing the vendor"
            .to_string()
    ));
    assert_eq!(pr["chosen_vendor_status"], "not_evaluated");
    let over = pr["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| str_of(&w["text"]).starts_with("Above the budget"))
        .cloned()
        .expect("budget warning");
    assert_eq!(num(&over["vars"]["over"]), 1_000_000.0);
    // With the reasons given the quotation warnings go; two chosen quotations are refused.
    let body = merged(
        &pick(
            &pr,
            &["date", "title", "cost_centre", "items", "quotations"],
        ),
        json!({"budget": 60_000_000, "selection_reason": "Garansi 2 tahun",
               "exception_reason": "Hanya dua distributor resmi", "coi_status": "none"}),
    );
    let fixed = app
        .put(&format!("/api/records/procurements/{}", str_of(&pr["id"])))
        .json(body)
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(num(&fixed["warning_count"]), 0.0);
    let two = json!([{"vendor_id": v1["id"], "amount": 1, "chosen": true}, {"vendor_id": v2["id"], "amount": 2, "chosen": true}]);
    assert_eq!(
        post_code(
            &app,
            "procurements",
            json!({"date": "2026-10-10", "title": "X", "cost_centre": "office", "quotations": two}),
            &admin_headers
        ),
        422
    );
    // Below 10 jt one quotation is enough.
    let small = post(
        &app,
        "procurements",
        json!({"date": "2026-10-11", "title": "ATK", "cost_centre": "office", "coi_status": "none",
               "items": [{"description": "Kertas", "qty": 10, "est_price": 50_000}],
               "quotations": [{"vendor_name": "Toko", "amount": 500_000, "chosen": true}]}),
        &admin_headers,
    );
    // (records.save takes the number before the checks, so the refused card above used PR-2026-002.)
    assert!(
        str_of(&small["number"]).starts_with("PR-2026-")
            && num(&small["required_quotes"]) == 1.0
            && num(&small["warning_count"]) == 0.0
    );
}

#[test]
fn test_procurement_flow_requester_to_paid() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let requester = h(&app, "req@example.com", "general");
    let other = h(&app, "other@example.com", "general");
    let manager = h(&app, "mgr@example.com", "manager");
    let finance = h(&app, "fin@example.com", "finance");
    let v1 = post(
        &app,
        "vendors",
        json!({"name": "Vendor C", "category": "parts"}),
        &admin_headers,
    );
    let v2 = post(
        &app,
        "vendors",
        json!({"name": "Vendor D", "category": "parts"}),
        &admin_headers,
    );
    // 20 jt estimate -> two quotations needed; chosen 22.2 jt is the lowest.
    let pr = post(
        &app,
        "procurements",
        json!({"date": "2026-10-12", "title": "Batang bor", "requester": "req@example.com", "cost_centre": "field_ops",
               "coi_status": "none",
               "items": [{"description": "Batang bor NW 3 m", "qty": 10, "est_price": 2_000_000}],
               "quotations": [{"vendor_id": v1["id"], "amount": 22_200_000, "chosen": true},
                              {"vendor_id": v2["id"], "amount": 23_000_000}]}),
        &requester,
    );
    assert!(num(&pr["warning_count"]) == 0.0 && num(&pr["approved_amount"]) == 22_200_000.0);
    // Staff see only their own procurement cards.
    assert_eq!(
        app.get("/api/records/procurements")
            .headers(&other)
            .send()
            .json(),
        json!([])
    );
    assert_eq!(
        app.get(&format!("/api/records/procurements/{}", str_of(&pr["id"])))
            .headers(&other)
            .send()
            .status,
        404
    );
    let url = format!("/api/records/procurements/{}/workflow", str_of(&pr["id"]));
    let po_body = json!({"procurement_id": pr["id"], "vendor_id": v1["id"], "date": "2026-10-15", "status": "issued", "tax_pct": 11,
                         "items": [{"description": "Batang bor NW 3 m", "qty": 10, "unit_price": 1_000_000},
                                   {"description": "Kopling", "qty": 5, "unit_price": 2_000_000}]});
    // Not approved yet: a purchase order cannot be issued (a draft can).
    assert_eq!(
        post_code(&app, "purchase_orders", po_body.clone(), &finance),
        422
    );
    let step = |action: &str, headers: &Headers| {
        app.post(&url)
            .json(json!({"action": action}))
            .headers(headers)
            .send()
            .json()["wf_status"]
            .clone()
    };
    assert_eq!(step("submit", &requester), "submitted");
    assert_eq!(step("review", &manager), "reviewed");
    assert_eq!(step("approve", &admin_headers), "approved");
    let status_of = |headers: &Headers| {
        by_id(
            &app.get("/api/erp/ops/procurement-status")
                .headers(headers)
                .send()
                .json(),
            &pr["id"],
        )
    };
    let stage = status_of(&requester);
    assert!(stage["stage"] == "approved" && stage["ordered"].is_null()); // requester does not see PO amounts
                                                                         // PO: 10 x 1 jt + 5 x 2 jt = 20 jt + VAT 11% 2.2 jt = 22.2 jt; receipts 10 + 2 of 15 units = 80%.
    let po = post(
        &app,
        "purchase_orders",
        merged(
            &po_body,
            json!({"receipts": [{"date": "2026-10-20", "line": 1, "qty": 10},
                                {"date": "2026-10-20", "line": 2, "qty": 2}]}),
        ),
        &finance,
    );
    assert!(
        str_of(&po["number"]).starts_with("PO-2026-")
            && num(&po["subtotal"]) == 20_000_000.0
            && num(&po["tax"]) == 2_200_000.0
            && num(&po["total"]) == 22_200_000.0
    );
    assert!(
        num(&po["received_pct"]) == 80.0
            && po["progress"] == "partly_received"
            && num(&po["warning_count"]) == 0.0
    );
    let st = status_of(&finance);
    assert!(st["stage"] == "partly_received" && num(&st["ordered"]) == 22_200_000.0);
    let po_url = format!("/api/records/purchase_orders/{}", str_of(&po["id"]));
    // A receipt for an item number that does not exist is refused.
    assert_eq!(
        app.put(&po_url)
            .json(merged(
                &po_body,
                json!({"receipts": [{"date": "2026-10-21", "line": 3, "qty": 1}]})
            ))
            .headers(&finance)
            .send()
            .status,
        422
    );
    // Rest received, invoice matching the PO, paid.
    let mut receipts = po["receipts"].as_array().cloned().unwrap_or_default();
    receipts.push(json!({"date": "2026-10-22", "line": 2, "qty": 3}));
    let done = app
        .put(&po_url)
        .json(merged(
            &po_body,
            json!({"receipts": receipts, "invoice_no": "INV-V-9", "invoice_date": "2026-10-23",
                   "invoice_amount": 22_200_000, "paid_date": "2026-10-25"}),
        ))
        .headers(&finance)
        .send()
        .json();
    assert!(
        num(&done["received_pct"]) == 100.0
            && done["progress"] == "paid"
            && num(&done["warning_count"]) == 0.0
    );
    // A second PO above the approved amount and from another vendor is warned about.
    let extra = post(
        &app,
        "purchase_orders",
        merged(
            &po_body,
            json!({"vendor_id": v2["id"], "status": "draft",
                   "items": [{"description": "Tambahan", "qty": 1, "unit_price": 1_000_000}]}),
        ),
        &finance,
    );
    let t = texts(&extra["warnings"]);
    assert!(t.contains(&"The vendor differs from the chosen quotation".to_string()));
    assert!(t
        .iter()
        .any(|x| x.starts_with("Purchase orders exceed the approved amount")));
    // Drafts do not move the stage: still paid.
    let st = status_of(&finance);
    assert!(st["stage"] == "paid" && num(&st["paid"]) == 22_200_000.0);
}

// --------------------------------------------------------------------------- performance cards

fn kpis() -> Value {
    json!([
        {"perspective": "financial", "kpi": "Pendapatan proyek", "unit": "Rp miliar", "target": 10, "weight": 40, "polarity": "higher", "actual": 12},
        {"perspective": "customer", "kpi": "Keluhan klien", "unit": "kali", "target": 4, "weight": 30, "polarity": "lower", "actual": 3},
        {"perspective": "internal", "kpi": "Laporan tepat waktu", "unit": "laporan", "target": 20, "weight": 30, "polarity": "higher", "actual": 15},
    ])
}

fn comps() -> Value {
    json!([{"competency": "Kerja sama", "weight": 50, "score": "3"}, {"competency": "K3", "weight": 50, "score": "4"}])
}

#[test]
fn test_performance_card_scores_validation_and_privacy() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let staff = h(&app, "engineer@example.com", "general");
    let colleague = h(&app, "colleague@example.com", "general");
    let manager = h(&app, "lead@example.com", "manager");
    let body = json!({"employee": "engineer@example.com", "employee_name": "Staf Teknik", "position": "Site engineer",
                      "period_type": "annual", "period_start": "2026-01-01", "period_end": "2026-12-31", "kpis": kpis(),
                      "competencies": comps(), "kpi_share_pct": 70});
    let card = post(&app, "performance_cards", body.clone(), &staff);
    // KPIs: 120% (cap) x 40 = 48; (2 - 3/4) = 125% -> cap 120% x 30 = 36; 75% x 30 = 22.5 -> KPI score 106.5.
    // Behaviour: 3 -> 100% x 50 = 50; 4 -> 110% x 50 = 55 -> 105. Final 106.5 x 0.7 + 105 x 0.3 = 106.05 -> Very good.
    assert!(
        num(&card["kpi_weight_total"]) == 100.0
            && num(&card["kpi_score"]) == 106.5
            && num(&card["competency_score"]) == 105.0
    );
    assert!(
        num(&card["final_score"]) == 106.05
            && card["rating"] == "very_good"
            && card["title"] == "Staf Teknik – 2026"
    );
    let persp = &card["scorecard"]["tables"][1]["rows"];
    assert_py_eq!(
        persp,
        json!([
            ["Financial", 40, 48],
            ["Customer", 30, 36],
            ["Internal process", 30, 22.5]
        ])
    );
    // Weights must add up to 100%.
    let k = kpis();
    let bad = merged(
        &body,
        json!({"kpis": [merged(&k[0], json!({"weight": 50})), k[1]]}),
    );
    assert_eq!(post_code(&app, "performance_cards", bad, &staff), 422);
    // Without every actual there is no final score yet.
    let no_actuals: Vec<Value> = k
        .as_array()
        .unwrap()
        .iter()
        .map(|x| merged(x, json!({"actual": null})))
        .collect();
    let plan = post(
        &app,
        "performance_cards",
        merged(
            &body,
            json!({"period_start": "2027-01-01", "period_end": "2027-12-31", "kpis": no_actuals}),
        ),
        &staff,
    );
    assert!(
        plan["final_score"].is_null()
            && plan["rating"] == ""
            && plan["kpi_score"].is_null()
            && num(&plan["competency_score"]) == 105.0
    );
    // Staff see only their own cards; the manager sees all of them.
    assert_eq!(
        app.get("/api/records/performance_cards")
            .headers(&colleague)
            .send()
            .json(),
        json!([])
    );
    assert_eq!(
        app.get(&format!(
            "/api/records/performance_cards/{}",
            str_of(&card["id"])
        ))
        .headers(&colleague)
        .send()
        .status,
        404
    );
    assert_eq!(
        app.get("/api/records/performance_cards")
            .headers(&manager)
            .send()
            .json()
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    // Employee drafts -> superior reviews -> approver approves.
    let url = format!(
        "/api/records/performance_cards/{}/workflow",
        str_of(&card["id"])
    );
    let act = |action: &str, headers: &Headers| {
        app.post(&url)
            .json(json!({"action": action}))
            .headers(headers)
            .send()
    };
    assert_eq!(act("submit", &staff).json()["wf_status"], "submitted");
    assert_eq!(act("review", &colleague).status, 404);
    assert_eq!(act("review", &manager).json()["wf_status"], "reviewed");
    assert_eq!(
        act("approve", &admin_headers).json()["wf_status"],
        "approved"
    );
}

// --------------------------------------------------------------------------- overview

#[test]
fn test_ops_overview_shape_and_roles() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let staff = h(&app, "viewer@example.com", "general");
    assert_eq!(
        app.get("/api/erp/ops/overview")
            .headers(&staff)
            .send()
            .status,
        403
    );
    post(
        &app,
        "equipment",
        json!({"code": "TS-01", "name": "Total station", "category": "survey", "status": "available",
               "calibration_months": 12}),
        &admin_headers,
    );
    post(
        &app,
        "equipment",
        json!({"code": "PM-01", "name": "Pompa", "category": "pump", "status": "broken"}),
        &admin_headers,
    );
    post(
        &app,
        "fixed_assets",
        json!({"code": "FA-010", "name": "Laptop", "category": "office_it", "acquisition_date": "2025-01-01",
               "cost": 24_000_000, "tax_group": "g1", "tax_method": "straight_line", "book_method": "same_as_tax"}),
        &admin_headers,
    );
    let res = app
        .get("/api/erp/ops/overview")
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200, "{}", res.text());
    let data = res.json();
    let keys: BTreeSet<&str> = data
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "as_of",
            "equipment",
            "maintenance",
            "procurement",
            "assets",
            "performance",
            "laboratory"
        ])
    );
    assert_eq!(num(&data["equipment"]["total"]), 2.0);
    assert_py_eq!(
        data["equipment"]["by_status"],
        json!({"available": 1, "broken": 1})
    );
    assert_eq!(num(&data["maintenance"]["calibration_overdue"]), 1.0); // never calibrated
    assert!(num(&data["assets"]["count"]) == 1.0 && num(&data["assets"]["cost"]) == 24_000_000.0);
    // Laptop, group 1 (4 years): 0.5 jt a month; accumulated = months since Jan 2025 through this month.
    let now = erp_ops::today();
    let months = 48.min((now.year() - 2025) * 12 + now.month() as i32);
    assert_eq!(
        num(&data["assets"]["accumulated_book"]),
        500_000.0 * f64::from(months)
    );
    assert!(
        num(&data["procurement"]["in_progress"]) == 0.0
            && num(&data["performance"]["cards"]) == 0.0
    );
    // Finance gets the overview too, but sees only its own performance cards.
    let fin = h(&app, "fin2@example.com", "finance");
    assert_eq!(
        num(&app.get("/api/erp/ops/overview").headers(&fin).send().json()["performance"]["cards"]),
        0.0
    );
}

// --------------------------------------------------------------------------- vendor evaluation, conflict of interest, segregation of duties

fn scores_ok() -> Value {
    json!({"score_quality": "4", "score_delivery": "3", "score_price": "5", "score_hse": "4", "score_responsiveness": "2"})
}

fn scores_bad() -> Value {
    json!({"score_quality": "2", "score_delivery": "2", "score_price": "3", "score_hse": "3", "score_responsiveness": "2"})
}

fn evaluations() -> Vec<soilboring_server::records::Record> {
    erp_ops::list("vendor_evaluations").expect("vendor_evaluations")
}

#[test]
fn test_vendor_evaluation_scores_outcomes_and_standing() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let v = post(
        &app,
        "vendors",
        json!({"name": "Bengkel Hidrolik", "category": "workshop"}),
        &admin_headers,
    );
    let vid = str_of(&v["id"]);
    // Weights 30/25/20/15/10; scores as % of 5: 80, 60, 100, 80, 40
    // -> (30x80 + 25x60 + 20x100 + 15x80 + 10x40) / 100 = (2400 + 1500 + 2000 + 1200 + 400) / 100 = 75.0 -> approved (from 75).
    let e1 = post(
        &app,
        "vendor_evaluations",
        merged(
            &json!({"vendor_id": v["id"], "date": "2025-09-01"}),
            scores_ok(),
        ),
        &admin_headers,
    );
    assert!(
        num(&e1["score_pct"]) == 75.0
            && e1["outcome"] == "approved"
            && e1["next_evaluation"] == "2026-09-01"
            && num(&e1["warning_count"]) == 0.0
    );
    assert_py_eq!(
        e1["weights"],
        json!({"quality": 30, "delivery": 25, "price": 20, "hse": 15, "responsiveness": 10})
    );
    let st = erp_ops::vendor_standing(&vid, &evaluations(), today());
    assert!(st["status"] == "approved" && st["reevaluation_overdue"] == true);
    // The activity log names an evaluation by its vendor, not by the evaluation's internal ID.
    let events = app.get("/api/audit").headers(&admin_headers).send().json();
    assert!(events
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "vendor_evaluations.created" && e["target"] == "Bengkel Hidrolik")); // due 1 Sep 2026, before 26 Oct 2026
                                                                                                     // 40, 40, 60, 60, 40 -> (1200 + 1000 + 1200 + 900 + 400) / 100 = 47.0 -> below 60: blocked; no improvement actions written.
    let e2 = post(
        &app,
        "vendor_evaluations",
        merged(
            &json!({"vendor_id": v["id"], "date": "2026-10-20"}),
            scores_bad(),
        ),
        &admin_headers,
    );
    assert!(
        num(&e2["score_pct"]) == 47.0
            && e2["outcome"] == "blocked"
            && num(&e2["warning_count"]) == 1.0
    );
    let st = erp_ops::vendor_standing(&vid, &evaluations(), today());
    assert!(
        st["status"] == "blocked"
            && st["date"] == "2026-10-20"
            && st["reevaluation_overdue"] != true
    );
    // 68 would be conditional (60 to below 75); a serious breach blocks whatever the score, and needs a description.
    let cfg = erp_ops::Settings::defaults();
    assert_eq!(
        erp_ops::vendor_outcome(Some(68.0), false, &cfg),
        "conditional"
    );
    assert_eq!(erp_ops::vendor_outcome(Some(95.0), true, &cfg), "blocked");
    assert_eq!(
        post_code(
            &app,
            "vendor_evaluations",
            merged(
                &merged(
                    &json!({"vendor_id": v["id"], "date": "2026-10-21"}),
                    scores_ok()
                ),
                json!({"critical_issue": true})
            ),
            &admin_headers
        ),
        422
    );
    // Missing a score: no outcome yet.
    let part = post(
        &app,
        "vendor_evaluations",
        json!({"vendor_id": v["id"], "date": "2026-10-22", "score_quality": "5"}),
        &admin_headers,
    );
    assert!(
        part["score_pct"].is_null() && part["outcome"] == "" && num(&part["warning_count"]) == 1.0
    );
    let list = app
        .get("/api/erp/ops/vendor-standing")
        .headers(&admin_headers)
        .send()
        .json();
    let b = list
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "Bengkel Hidrolik")
        .cloned()
        .expect("vendor on the board");
    assert!(b["status"] == "blocked" && num(&b["score"]) == 47.0);
}

#[test]
fn test_blocked_vendor_purchase_order_and_segregation_of_duties() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let requester = h(&app, "req2@example.com", "general");
    let manager = h(&app, "mgr2@example.com", "manager");
    let v = post(
        &app,
        "vendors",
        json!({"name": "Toko Bermasalah", "category": "parts"}),
        &admin_headers,
    );
    post(
        &app,
        "vendor_evaluations",
        merged(
            &merged(
                &json!({"vendor_id": v["id"], "date": "2026-10-01"}),
                scores_bad(),
            ),
            json!({"actions": "Perbaiki pengiriman"}),
        ),
        &admin_headers,
    );
    // 3 x 1 jt = 3 jt: one quotation is enough; a conflict of interest is declared without saying how it is handled.
    let pr = post(
        &app,
        "procurements",
        json!({"date": "2026-10-12", "title": "Seal hidrolik", "requester": "req2@example.com", "cost_centre": "workshop",
               "items": [{"description": "Seal kit", "qty": 3, "est_price": 1_000_000}],
               "quotations": [{"vendor_id": v["id"], "amount": 3_000_000, "chosen": true}],
               "coi_status": "declared", "coi_details": "Pemohon bersaudara dengan pemilik toko"}),
        &requester,
    );
    let t = texts(&pr["warnings"]);
    assert_eq!(pr["chosen_vendor_status"], "blocked");
    assert_eq!(
        t,
        [
            "The chosen vendor is blocked after its evaluation on {date} (score {score}%): choose another vendor",
            "Describe the declared conflict of interest and how it is handled"
        ]
    );
    assert_py_eq!(
        pr["warnings"][0]["vars"],
        json!({"date": "2026-10-01", "score": 47})
    );
    let url = format!("/api/records/procurements/{}/workflow", str_of(&pr["id"]));
    let act = |action: &str, headers: &Headers| {
        app.post(&url)
            .json(json!({"action": action}))
            .headers(headers)
            .send()
    };
    act("submit", &requester);
    act("review", &manager);
    assert_eq!(
        act("approve", &admin_headers).json()["wf_status"],
        "approved"
    );
    let po = json!({"procurement_id": pr["id"], "vendor_id": v["id"], "date": "2026-10-15", "status": "issued",
                    "items": [{"description": "Seal kit", "qty": 3, "unit_price": 1_000_000}]});
    // Issuing to a blocked vendor is refused; a draft is kept with warnings. The admin approved the card
    // and also raises the order: segregation of duties is flagged.
    let res = app
        .post("/api/records/purchase_orders")
        .json(po.clone())
        .headers(&admin_headers)
        .send();
    assert!(res.status == 422 && res.detail().contains("blocked"));
    let draft = post(
        &app,
        "purchase_orders",
        merged(&po, json!({"status": "draft"})),
        &admin_headers,
    );
    let t = texts(&draft["warnings"]);
    assert!(t.contains(&"This vendor is blocked after its evaluation on {date}".to_string()));
    assert!(t.iter().any(|x| x.contains("segregation of duties")));
    // Raised by someone other than the approver: no segregation warning.
    let fin = h(&app, "fin3@example.com", "finance");
    let other = post(
        &app,
        "purchase_orders",
        merged(&po, json!({"status": "draft"})),
        &fin,
    );
    assert!(!texts(&other["warnings"])
        .iter()
        .any(|x| x.contains("segregation of duties")));
}

// --------------------------------------------------------------------------- maintenance performance

#[test]
fn test_maintenance_metrics_by_hand() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let eq = post(
        &app,
        "equipment",
        json!({"code": "DR-09", "name": "Mesin bor 9", "category": "drill_rig", "status": "available",
               "in_service_date": "2026-01-01", "service_days": 90, "calibration_months": 12,
               "last_calibration": "2025-05-01"}),
        &admin_headers,
    );
    post(
        &app,
        "equipment",
        json!({"code": "DR-10", "name": "Mesin bor baru", "category": "drill_rig", "status": "available",
               "in_service_date": "2026-07-01"}),
        &admin_headers,
    );
    let wo = |kw: Value| {
        post(
            &app,
            "work_orders",
            merged(&json!({"equipment_id": eq["id"], "description": "x"}), kw),
            &admin_headers,
        )
    };
    // Repair reported 10 Feb, work 11-13 Feb: down from the report to restoration = 3 days.
    let r1 = wo(
        json!({"type": "corrective", "status": "completed", "date": "2026-02-10", "start_date": "2026-02-11",
               "completed_date": "2026-02-13"}),
    );
    assert_eq!(num(&r1["downtime"]), 3.0);
    wo(
        json!({"type": "corrective", "status": "completed", "date": "2026-04-01", "completed_date": "2026-04-02",
              "downtime_days": 0.5}),
    );
    wo(json!({"type": "corrective", "status": "open", "date": "2026-06-28"})); // a failure still being repaired
                                                                               // Service planned 31 Mar, done 20 Apr: window 20% x 90 = 18 days -> 18 Apr: late. Same-day work: 0 days down.
    wo(
        json!({"type": "preventive", "status": "completed", "date": "2026-03-25", "planned_date": "2026-03-31",
              "start_date": "2026-04-20", "completed_date": "2026-04-20"}),
    );
    // Calibration planned 1 May, done 10 May: window min(20% x 365, 28) = 28 days -> on time; 1 day down.
    wo(
        json!({"type": "calibration", "status": "completed", "date": "2026-05-01", "planned_date": "2026-05-01",
              "completed_date": "2026-05-10", "calibration_result": "pass", "certificate_no": "C-1", "downtime_days": 1}),
    );
    wo(
        json!({"type": "preventive", "status": "open", "date": "2026-06-20", "planned_date": "2026-06-29"}),
    );
    let m = erp_ops::maintenance_metrics(
        Some(day(2026, 1, 1)),
        Some(day(2026, 6, 30)),
        Some(day(2026, 7, 1)),
    )
    .expect("maintenance_metrics");
    let f = &m["fleet"];
    // Required 1 Jan - 30 Jun = 181 days (DR-10 not yet in service); down 3 + 0.5 + 0 + 1 = 4.5; up 176.5.
    assert!(
        num(&f["equipment"]) == 1.0
            && num(&f["required_days"]) == 181.0
            && num(&f["downtime_days"]) == 4.5
    );
    assert_eq!(num(&f["availability_pct"]), 97.5); // 176.5 / 181 = 97.51 %
    assert!(num(&f["failures"]) == 3.0 && num(&f["mtbf_days"]) == 58.8); // 176.5 / 3
    assert!(num(&f["repairs_completed"]) == 2.0 && num(&f["mttr_days"]) == 1.75); // (3 + 0.5) / 2
    assert_eq!(num(&f["preventive_pct"]), 50.0); // 2 scheduled of 4 completed
                                                 // PM compliance: calibration on time, service late, the open service (planned 29 Jun, window to 17 Jul) not counted yet.
    assert_eq!(
        (
            num(&f["pm_on_time"]),
            num(&f["pm_late"]),
            num(&f["pm_compliance_pct"])
        ),
        (1.0, 1.0, 50.0)
    );
    assert!(
        num(&m["equipment"][0]["pm_pending"]) == 1.0 && m["tables"][0]["rows"][0][0] == "DR-09"
    );
    // On 26 Oct the open service is past its window: 1 of 3 on time.
    let later =
        erp_ops::maintenance_metrics(Some(day(2026, 1, 1)), Some(day(2026, 6, 30)), Some(today()))
            .expect("maintenance_metrics");
    assert_eq!(num(&later["fleet"]["pm_compliance_pct"]), 33.3);
    let res = app
        .get("/api/erp/ops/maintenance-metrics?from=2026-01-01&to=2026-06-30")
        .headers(&admin_headers)
        .send();
    assert!(
        res.status == 200
            && res.json()["period"] == json!({"from": "2026-01-01", "to": "2026-06-30"})
    );
    assert_eq!(
        app.get("/api/erp/ops/maintenance-metrics?from=2026-07-01&to=2026-06-30")
            .headers(&admin_headers)
            .send()
            .status,
        422
    );
}

#[test]
fn test_impairment_indicated_on_fixed_asset() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    // Land (not depreciated): book value 900 jt, recoverable 700 jt -> indicated impairment loss 200 jt.
    let land = post(
        &app,
        "fixed_assets",
        json!({"code": "FA-020", "name": "Tanah gudang", "category": "land", "acquisition_date": "2020-05-01",
               "cost": 900_000_000, "tax_group": "none", "tax_method": "straight_line", "book_method": "same_as_tax",
               "impairment_review_date": "2025-12-31", "impairment_indicators": ["value_decline"],
               "recoverable_amount": 700_000_000}),
        &admin_headers,
    );
    assert!(
        num(&land["impairment_loss"]) == 200_000_000.0 && num(&land["book_value"]) == 900_000_000.0
    );
    let vals = values(&land["schedule"]["values"]);
    assert_eq!(
        num(&vals["Impairment loss indicated (not in the schedule)"]),
        200_000_000.0
    );
    assert!(land["schedule"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| str_of(n).contains("PSAK 236")));
    // Recoverable amount above the book value: no loss.
    let rec = |v: Value| v.as_object().cloned().unwrap_or_default();
    assert_eq!(
        erp_ops::impairment_indicated(
            &rec(json!({"recoverable_amount": 1_000_000_000})),
            900_000_000.0,
            false
        ),
        Some(0.0)
    );
    assert_eq!(
        erp_ops::impairment_indicated(&rec(json!({})), 900_000_000.0, false),
        None
    );
}
