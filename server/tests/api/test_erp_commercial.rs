//! Port of `backend/tests/test_erp_commercial.py`: commercial ERP (blueprint A.1): difficulty
//! index, PBD, conversion to client rates, client decision, weekly work plan, bank guarantees /
//! SKBDN, receivables, client card and overview. Every expected figure is worked out by hand in
//! the comments.
//!
//! The pure calculations of that file (`test_difficulty_index_defaults_and_zone`,
//! `test_zone_table_matches_blueprint`, `test_conversion_separate_and_minimum_price`,
//! `test_contract_values_and_gantt_rounding`, `test_earned_value_bands_and_edge_cases`,
//! `test_expected_credit_loss_provision_matrix`) are unit tests in `src/erp_commercial.rs`.

use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};
use soilboring_server::erp_commercial as calc;

use crate::common::*;

/// The `people` fixture.
struct People {
    admin: Headers,
    mgr: Headers,
    mgr2: Headers,
    fin: Headers,
    gen: Headers,
}

fn people(app: &TestApp) -> People {
    let admin = app.admin_headers();
    let login = |email: &str, role: &str| {
        let (email, password) = app.make_user(email, DEFAULT_PASSWORD, role);
        app.login_headers(&email, &password)
    };
    People {
        mgr: login("pm@example.com", "manager"),
        mgr2: login("pm2@example.com", "manager"),
        fin: login("fin@example.com", "finance"),
        gen: login("field@example.com", "general"),
        admin,
    }
}

/// `_post(client, headers, entity, data, status=201)`
fn post_status(app: &TestApp, h: &Headers, entity: &str, data: Value, status: u16) -> Value {
    let res = app
        .post(&format!("/api/records/{entity}"))
        .json(data)
        .headers(h)
        .send();
    assert_eq!(res.status, status, "{}", res.text());
    res.json()
}

fn post(app: &TestApp, h: &Headers, entity: &str, data: Value) -> Value {
    post_status(app, h, entity, data, 201)
}

/// `_base(client, h)`: a client, a project and a rate.
fn base(app: &TestApp, h: &Headers) -> (Value, Value, Value) {
    let c = post(
        app,
        h,
        "clients",
        json!({"name": "Klien Uji", "type": "private", "pricing_tier": "client"}),
    );
    let p = post(
        app,
        h,
        "projects",
        json!({"code": "P-1", "name": "Proyek Uji", "client_id": c["id"], "status": "tender",
               "province": "JT", "location": "Semarang", "services": ["geotechnical", "laboratory"],
               "start_date": "2025-02-01"}),
    );
    let rate = post(
        app,
        h,
        "rates",
        json!({"code": "DRL-30", "description": "Drilling 30 m", "unit": "m", "line": "geotechnical",
               "price": 750000, "internal_price": 600000, "min_price": 500000}),
    );
    (c, p, rate)
}

/// `_scores()`: every factor scored 3; the zone row says 5 but the zone (C → index 1) overrides it.
fn scores() -> Value {
    Value::Array(
        calc::default_factors()
            .iter()
            .map(|f| {
                let score = if f.key == "zone" { 5 } else { 3 };
                json!({"key": f.key, "factor": f.factor, "score": score})
            })
            .collect(),
    )
}

/// `_pbd_data(p, rate, **extra)`
fn pbd_data(p: &Value, rate: &Value, extra: Value) -> Value {
    let data = json!({
        "date": "2026-10-01", "project_id": p["id"], "scope": "partial", "services": ["geotechnical"], "duration_weeks": 6,
        "difficulty": scores(), "margin_pct": 30, "tax_pct": 11, "rounding": "1000", "conversion": "spread",
        "costs": [
            {"section": "work", "rate_id": rate["id"], "description": "Drilling 30 m", "unit": "m", "qty": 60, "unit_cost": 400000},
            {"section": "accommodation", "description": "Crew accommodation", "unit": "person-day", "qty": 5, "days": 20, "unit_cost": 150000},
            {"section": "mobilisation", "description": "Rig mobilisation", "unit": "ls", "qty": 1, "unit_cost": 6000000},
            {"section": "demobilisation", "description": "Rig demobilisation", "unit": "ls", "qty": 1, "unit_cost": 5000000},
        ],
    });
    merged(&data, extra)
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn texts(checks: &Value) -> Vec<String> {
    pluck(checks, "text")
}

/// `{v["label"]: v["value"] for v in values}`
fn values(list: &Value) -> HashMap<String, Value> {
    arr(list)
        .iter()
        .map(|v| (str_of(&v["label"]), v["value"].clone()))
        .collect()
}

fn rec(v: Value) -> calc::Rec {
    v.as_object().cloned().unwrap_or_default()
}

// --------------------------------------------------------------------------- A.1.1 / A.1.4 PBD and A.1.5 conversion

#[test]
fn test_pbd_calculation() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (c, p, rate) = base(&app, h);
    assert_eq!(p["zone"], "C");
    let pbd = post(&app, h, "pbd", pbd_data(&p, &rate, json!({})));
    assert!(str_of(&pbd["number"]).starts_with("PBD-2026-") && pbd["wf_status"] == "draft");
    assert!(
        pbd["client_id"] == c["id"]
            && pbd["province"] == "JT"
            && pbd["zone"] == "C"
            && pbd["location"] == "Semarang"
    );
    assert!(num(&pbd["difficulty_index"]) == 3.0 && num(&pbd["risk_premium_pct"]) == 11.0);
    // ABP = 60 × 400,000 + 5 × 20 × 150,000 + 6,000,000 + 5,000,000 = 24 + 15 + 6 + 5 M = 50,000,000
    assert_eq!(num(&pbd["abp"]), 50_000_000.0);
    assert_eq!(num(&pbd["risk_amount"]), 5_500_000.0); // 11 % of the ABP
    assert_eq!(num(&pbd["margin_amount"]), 15_000_000.0); // 30 % of the ABP
    assert_eq!(num(&pbd["bid_price"]), 70_500_000.0); // 50 + 5.5 + 15 M
    assert_eq!(num(&pbd["bid_with_vat"]), 78_255_000.0); // + 11 % VAT 7,755,000
                                                         // Minimum: drilling at its minimum 60 × 500,000 = 30 M, other lines at cost 26 M.
    assert_eq!(num(&pbd["min_client_price"]), 56_000_000.0);
    assert_eq!(num(&pbd["price_list_value"]), 45_000_000.0); // 60 × 750,000
    assert_eq!(num(&pbd["cost_ratio_pct"]), 70.92); // 50 / 70.5
    assert_eq!(pbd["approval_level"], "Approver 1"); // below 2 bn
    assert!(!arr(&pbd["checks"])
        .iter()
        .any(|x| x["level"] == "error" || x["level"] == "warn"));
    assert!(
        str_of(&pbd["result"]["summary"]).starts_with("Difficulty index = 3; Risk premium = 11 %")
    );
    let build: HashMap<String, Value> = arr(&pbd["result"]["tables"][0]["rows"])
        .iter()
        .map(|row| (str_of(&row[0]), row[2].clone()))
        .collect();
    assert!(num(&build["Bid price (excl. VAT)"]) == 70_500_000.0 && num(&build["Rounding"]) == 0.0);

    // The committee may set the risk premium itself; a thin margin breaks the cost ratio limit.
    let pbd2 = post(
        &app,
        h,
        "pbd",
        pbd_data(
            &p,
            &rate,
            json!({"risk_pct_override": 5, "margin_pct": 10, "rounding": "1000000"}),
        ),
    );
    // 50 M + 2.5 M + 5 M = 57.5 M → rounded up to 58 M; ratio 50 / 58 = 86.21 % > 75 %.
    assert!(num(&pbd2["bid_price"]) == 58_000_000.0 && num(&pbd2["cost_ratio_pct"]) == 86.21);
    let t = texts(&pbd2["checks"]);
    assert!(t.iter().any(|x| x.contains("above the company maximum")));
    assert!(t.iter().any(|x| x.contains("set by the committee")));
    // Below the minimum client price: margin 0 and premium 0 → 50 M < 56 M.
    let pbd3 = post(
        &app,
        h,
        "pbd",
        pbd_data(&p, &rate, json!({"risk_pct_override": 0, "margin_pct": 0})),
    );
    assert!(arr(&pbd3["checks"]).iter().any(|x| x["level"] == "error"));
}

#[test]
fn test_pbd_unit_cost_from_rate_buildup() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (_, p, _) = base(&app, h);
    // HPJ = 800,000 / 8 h × 0.5 h/unit = 50,000 per test
    let spt = post(
        &app,
        h,
        "rates",
        json!({"code": "SPT", "description": "SPT", "unit": "test", "price": 120000,
               "buildup": [{"section": "labour", "description": "Crew", "qty": 1, "unit_cost": 800000,
                            "life_hours": 8, "coef": 0.5}]}),
    );
    assert_eq!(num(&spt["cost_unit"]), 50000.0);
    let pbd = post(
        &app,
        h,
        "pbd",
        json!({"date": "2026-10-02", "project_id": p["id"], "costs": [
            {"section": "work", "rate_id": spt["id"], "description": "SPT", "qty": 10},
            {"section": "other", "description": "Unknown cost", "qty": 1}]}),
    );
    assert!(num(&pbd["costs"][0]["unit_cost"]) == 50000.0 && num(&pbd["abp"]) == 500000.0);
    assert_eq!(num(&pbd["margin_pct"]), 30.0); // company default
    assert!(arr(&pbd["checks"])
        .iter()
        .any(|x| str_of(&x["text"]).contains("No unit cost for")
            && str_of(&x["vars"]["items"]).contains("Unknown cost")));
    assert!(texts(&pbd["checks"])
        .iter()
        .any(|x| x.contains("Score the difficulty factors")));
}

/// `_approve(client, people, entity, record_id)`
fn approve(app: &TestApp, people: &People, entity: &str, record_id: &Value) {
    let url = format!("/api/records/{entity}/{}/workflow", str_of(record_id));
    let act = |action: &str, h: &Headers| {
        app.post(&url)
            .json(json!({"action": action}))
            .headers(h)
            .send()
    };
    assert_eq!(act("submit", &people.mgr).json()["wf_status"], "submitted");
    assert_eq!(act("review", &people.mgr2).json()["wf_status"], "reviewed");
    let res = act("approve", &people.admin);
    assert_eq!(res.json()["wf_status"], "approved", "{}", res.text());
}

#[test]
fn test_pbd_approval_and_quotation() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (_, p, rate) = base(&app, h);
    let pbd = post(&app, h, "pbd", pbd_data(&p, &rate, json!({})));
    let url = format!("/api/erp/commercial/pbd/{}/quotation", str_of(&pbd["id"]));
    assert_eq!(app.post(&url).json(json!({})).headers(h).send().status, 409); // not approved yet
    approve(&app, &people, "pbd", &pbd["id"]);
    assert_eq!(
        app.post(&url)
            .json(json!({}))
            .headers(&people.fin)
            .send()
            .status,
        403
    ); // finance cannot write quotations
    let res = app
        .post(&url)
        .json(json!({"date": "2026-10-20"}))
        .headers(h)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    let q = res.json();
    assert!(q["pbd_id"] == pbd["id"] && q["project_id"] == p["id"] && q["mob_demob"] == "included");
    assert!(q["valid_until"] == "2026-11-19" && q["status"] == "draft");
    // k = 1 + 11 % + 30 % = 1.41. Accommodation (15 M) spread over the drilling (24 M): loading 1.625.
    // Drilling 400,000 × 1.625 × 1.41 = 916,500 → 917,000; mob 6 M × 1.41 = 8,460,000; demob 7,050,000.
    let prices: Vec<Value> = arr(&q["items"])
        .iter()
        .map(|i| json!([i["description"], i["qty"], i["unit_price"]]))
        .collect();
    assert_py_eq!(
        Value::Array(prices),
        json!([
            ["Drilling 30 m", 60, 917000],
            ["Rig mobilisation", 1, 8460000],
            ["Rig demobilisation", 1, 7050000]
        ])
    );
    assert!(
        num(&q["subtotal"]) == 70_530_000.0
            && num(&q["tax"]) == 7_758_300.0
            && num(&q["total"]) == 78_288_300.0
    );
    assert_eq!(q["price_check"], "");
    // The approved PBD is locked, and it cannot be deleted while the quotation points at it.
    assert_eq!(
        app.delete(&format!("/api/records/pbd/{}", str_of(&pbd["id"])))
            .headers(&people.admin)
            .send()
            .status,
        409
    );
}

// --------------------------------------------------------------------------- A.1.2 client decision

#[test]
fn test_client_decision() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (c, p, rate) = base(&app, h);
    let pbd = post(&app, h, "pbd", pbd_data(&p, &rate, json!({})));
    let terms = json!([{"name": "Down payment", "percent": 30}, {"name": "Field work", "percent": 30},
                       {"name": "Final report", "percent": 40}]);
    let low = app
        .post("/api/records/client_decisions")
        .json(json!({"date": "2026-10-05", "pbd_id": pbd["id"], "decided_price": 50_000_000}))
        .headers(h)
        .send();
    assert!(low.status == 422 && low.detail().contains("minimum client price"));
    let cd = post(
        &app,
        h,
        "client_decisions",
        json!({"date": "2026-10-05", "pbd_id": pbd["id"], "decided_price": 72_000_000,
               "price_max": 71_000_000, "payment_terms": terms, "procurement": "tender"}),
    );
    assert!(
        cd["project_id"] == p["id"]
            && cd["client_id"] == c["id"]
            && str_of(&cd["number"]).starts_with("CD-2026-")
    );
    assert!(
        num(&cd["proposed_price"]) == 70_500_000.0
            && num(&cd["price_min"]) == 56_000_000.0
            && num(&cd["difficulty_index"]) == 3.0
    );
    assert!(
        num(&cd["risk_premium_pct"]) == 11.0 && cd["zone"] == "C" && cd["location"] == "Semarang"
    );
    // 30 / 30 / 40 % of 72 M
    let split: Vec<f64> = arr(&cd["result"]["tables"][0]["rows"])
        .iter()
        .map(|r| num(&r[2]))
        .collect();
    assert_eq!(split, [21_600_000.0, 21_600_000.0, 28_800_000.0]);
    let t = texts(&cd["checks"]);
    assert!(t.contains(&"The PBD is not approved yet.".to_string()));
    assert!(t.iter().any(|x| x.contains("above the highest price")));
    let bad = app
        .post("/api/records/client_decisions")
        .json(json!({"date": "2026-10-05"}))
        .headers(h)
        .send();
    assert!(bad.status == 422 && bad.detail().contains("PBD or the project"));
}

// --------------------------------------------------------------------------- A.1.6 weekly work plan

fn points(series: &Value) -> Value {
    series["points"].clone()
}

#[test]
fn test_work_plan() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (_, p, rate) = base(&app, h);
    let pbd = post(&app, h, "pbd", pbd_data(&p, &rate, json!({})));
    let acts = json!([{"activity": "Drilling", "start_week": 1, "end_week": 2, "weight_pct": 40},
                      {"activity": "Laboratory and report", "start_week": 2, "end_week": 4, "weight_pct": 60}]);
    // Gantt: week 1 = 40/2 = 20; week 2 = 20 + 60/3 = 40; weeks 3 and 4 = 20 → 20/40/20/20 %.
    let spread = app
        .post("/api/erp/commercial/work-plans/weeks")
        .json(json!({"activities": acts, "budget": 50_000_000}))
        .headers(h)
        .send()
        .json();
    let rows: Vec<Value> = arr(&spread)
        .iter()
        .map(|w| json!([w["week"], w["planned_pct"], w["budget_plan"]]))
        .collect();
    assert_py_eq!(
        Value::Array(rows),
        json!([
            [1, 20, 10_000_000],
            [2, 40, 20_000_000],
            [3, 20, 10_000_000],
            [4, 20, 10_000_000]
        ])
    );
    let weeks = json!([
        {"week": 1, "budget_plan": 10_000_000, "drawdown": 10_000_000, "realised": 9_000_000, "actual_pct": 15},
        {"week": 2, "budget_plan": 20_000_000, "drawdown": 20_000_000, "realised": 22_000_000, "actual_pct": 35},
        {"week": 3, "budget_plan": 12_000_000}, {"week": 4, "budget_plan": 8_000_000}]);
    let wp = post(
        &app,
        h,
        "work_plans",
        json!({"date": "2026-10-10", "project_id": p["id"], "pbd_id": pbd["id"], "start_date": "2026-10-12",
               "activities": acts, "weeks": weeks}),
    );
    assert!(
        str_of(&wp["number"]).starts_with("WP-2026-")
            && num(&wp["duration_weeks"]) == 4.0
            && num(&wp["report_week"]) == 2.0
    );
    assert!(
        num(&wp["total_plan"]) == 50_000_000.0
            && num(&wp["pbd_budget"]) == 50_000_000.0
            && num(&wp["pbd_weeks"]) == 6.0
    );
    assert!(
        num(&wp["total_drawdown"]) == 30_000_000.0 && num(&wp["total_realised"]) == 31_000_000.0
    );
    // Planned to week 2: 20 + 40 = 60 %; actual 15 + 35 = 50 % → 10 points behind.
    assert!(
        num(&wp["planned_to_date"]) == 60.0
            && num(&wp["actual_to_date"]) == 50.0
            && num(&wp["deviation"]) == -10.0
    );
    assert_eq!(num(&wp["cost_ratio_pct"]), 70.92); // max(plan 50 M, realised 31 M) / bid 70.5 M
    let t = texts(&wp["checks"]);
    assert!(t.contains(&"Realised cost to date is above the budget plan to date.".to_string())); // 31 M > 30 M
    assert!(
        t.iter().any(|x| x.contains("behind plan"))
            && !t.iter().any(|x| x.contains("PBD budget is"))
    );
    let s_curve = &wp["result"]["charts"][0];
    assert_py_eq!(
        points(&s_curve["series"][0]),
        json!([[0, 0], [1, 20], [2, 60], [3, 80], [4, 100]])
    );
    assert_py_eq!(
        points(&s_curve["series"][1]),
        json!([[0, 0], [1, 15], [2, 50]])
    );
    let row1 = &wp["result"]["tables"][0]["rows"][0];
    assert_py_eq!(
        Value::Array(arr(row1)[..4].to_vec()),
        json!([1, "2026-10-12", 20, 20])
    );
    // Earned value at week 2: BAC = weekly budget 50 M; PV = 50 M × 60 % = 30 M; EV = 50 M × 50 % = 25 M;
    // AC = 9 + 22 = 31 M. CV = 25 − 31 = −6 M; SV = 25 − 30 = −5 M; CPI = 25/31 = 0.806; SPI = 25/30 = 0.833;
    // EAC = BAC / CPI = 50 × 31 / 25 = 62 M; ETC = 62 − 31 = 31 M; VAC = 50 − 62 = −12 M; TCPI = 25 / 19 = 1.316.
    assert_py_eq!(
        json!([wp["bac"], wp["bac_source"], wp["pv"], wp["ev"], wp["ac"]]),
        json!([50_000_000, "plan", 30_000_000, 25_000_000, 31_000_000])
    );
    assert_py_eq!(
        json!([wp["cv"], wp["sv"], wp["cpi"], wp["spi"]]),
        json!([-6_000_000, -5_000_000, 0.806, 0.833])
    );
    assert_py_eq!(
        json!([wp["eac"], wp["etc"], wp["vac"], wp["tcpi"]]),
        json!([62_000_000, 31_000_000, -12_000_000, 1.316])
    );
    let checks = arr(&wp["checks"]);
    assert!(checks
        .iter()
        .any(|x| x["level"] == "warn" && x["vars"]["index"] == "CPI"));
    assert!(checks
        .iter()
        .any(|x| x["level"] == "warn" && x["vars"]["index"] == "SPI"));
    assert!(
        t.iter().any(|x| x.contains("TCPI")) && t.iter().any(|x| x.contains("EAC = BAC / CPI"))
    );
    let ev_chart = &wp["result"]["charts"][2];
    assert_eq!(ev_chart["title"], "Earned value: PV, EV and AC");
    // PV = 50 M × cumulative plan 20/60/80/100 %; EV = 50 M × 15/50 %; AC = 9/31 M (IDR million).
    let series: Vec<Value> = arr(&ev_chart["series"]).iter().map(points).collect();
    assert_py_eq!(
        Value::Array(series),
        json!([
            [[0, 0], [1, 10], [2, 30], [3, 40], [4, 50]],
            [[0, 0], [1, 7.5], [2, 25]],
            [[0, 0], [1, 9], [2, 31]]
        ])
    );
    let ev_table: HashMap<String, Value> = arr(&wp["result"]["tables"][2]["rows"])
        .iter()
        .map(|r| (str_of(&r[0]), r[1].clone()))
        .collect();
    assert!(
        num(&ev_table["Reporting week"]) == 2.0
            && num(&ev_table["EAC if the overrun does not recur"]) == 56_000_000.0
    ); // 31 + (50 − 25)
    assert_eq!(
        num(&ev_table["EAC with cost and schedule pressure"]),
        68_200_000.0
    ); // 31 + 25 / (25/31 × 25/30) = 31 + 37.2
       // The budget no longer matches the PBD and the plan runs longer than the PBD.
    let mut weeks2 = arr(&weeks);
    weeks2.push(json!({"week": 7, "budget_plan": 5_000_000}));
    let wp2 = post(
        &app,
        h,
        "work_plans",
        json!({"date": "2026-10-10", "project_id": p["id"], "pbd_id": pbd["id"], "activities": acts, "weeks": weeks2}),
    );
    let t = texts(&wp2["checks"]);
    assert!(
        t.iter().any(|x| x.contains("PBD budget is"))
            && t.iter().any(|x| x.contains("longer than"))
    );
    // Without a weekly budget the PBD budget (50 M) is the BAC; without any budget there is no earned value.
    let wp3 = post(
        &app,
        h,
        "work_plans",
        json!({"date": "2026-10-10", "project_id": p["id"], "pbd_id": pbd["id"], "activities": acts,
               "weeks": [{"week": 1, "realised": 9_000_000, "actual_pct": 20}]}),
    );
    // PV = EV = 50 M × 20 % = 10 M; CPI = 10 / 9 = 1.111; SPI = 1.
    assert!(
        wp3["bac_source"] == "pbd"
            && num(&wp3["ev"]) == 10_000_000.0
            && num(&wp3["cpi"]) == 1.111
            && num(&wp3["spi"]) == 1.0
    );
    let wp4 = post(
        &app,
        h,
        "work_plans",
        json!({"date": "2026-10-10", "project_id": p["id"], "activities": acts,
               "weeks": [{"week": 1, "realised": 9_000_000, "actual_pct": 20}]}),
    );
    assert!(
        wp4["cpi"].is_null()
            && wp4["bac"].is_null()
            && texts(&wp4["checks"])
                .iter()
                .any(|x| x.contains("earned value"))
    );
    let bad = app
        .post("/api/records/work_plans")
        .json(json!({"date": "2026-10-10", "project_id": p["id"],
                     "activities": [{"activity": "x", "start_week": 3, "end_week": 2}]}))
        .headers(h)
        .send();
    assert_eq!(bad.status, 422);
    let dup = app
        .post("/api/records/work_plans")
        .json(json!({"date": "2026-10-10", "project_id": p["id"], "weeks": [{"week": 1}, {"week": 1}]}))
        .headers(h)
        .send();
    assert_eq!(dup.status, 422);
}

// --------------------------------------------------------------------------- A.1.8 contracts, A.1.9 guarantees and SKBDN

#[test]
fn test_guarantee_and_contract_kinds() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (_, p, _) = base(&app, h);
    post_status(
        &app,
        &people.admin,
        "settings",
        json!({"company_name": "Perusahaan Uji"}),
        201,
    );
    let k = post(
        &app,
        h,
        "contracts",
        json!({"number": "K-1", "kind": "contract", "project_id": p["id"], "date": "2026-10-01",
               "value": 111_000_000, "status": "signed", "end_date": "2027-03-31"}),
    );
    let sub = post(
        &app,
        h,
        "contracts",
        json!({"number": "SUB-1", "kind": "subcontract", "parent_contract_id": k["id"], "project_id": p["id"],
               "date": "2026-10-02", "value": 20_000_000, "status": "signed", "subcontractor": "CV Bor"}),
    );
    assert!(sub["kind"] == "subcontract" && sub["parent_contract_id"] == k["id"]);
    let g = post(
        &app,
        &people.fin,
        "guarantees",
        json!({"date": "2026-10-03", "type": "performance", "project_id": p["id"], "contract_id": k["id"],
               "required_pct": 5, "fee_pct": 1, "collateral_pct": 10, "status": "requested",
               "issue_date": "2026-10-05", "expiry_date": "2027-02-28"}),
    );
    // 5 % of 111 M = 5,550,000; fee 1 % = 55,500; collateral 10 % = 555,000
    assert!(
        num(&g["amount"]) == 5_550_000.0
            && num(&g["pct_of_contract"]) == 5.0
            && num(&g["fee_amount"]) == 55_500.0
            && num(&g["collateral_amount"]) == 555_000.0
    );
    assert!(
        g["direction"] == "issued"
            && g["beneficiary"] == "Klien Uji"
            && str_of(&g["number"]).starts_with("BG-2026-")
    );
    assert!(texts(&g["checks"])
        .iter()
        .any(|x| x.contains("expires before the contract work ends")));
    let s = post(
        &app,
        h,
        "guarantees",
        json!({"date": "2026-10-03", "type": "skbdn", "project_id": p["id"], "contract_id": k["id"],
               "amount": 111_000_000, "status": "requested"}),
    );
    assert!(
        s["direction"] == "received"
            && s["beneficiary"] == "Perusahaan Uji"
            && num(&s["pct_of_contract"]) == 100.0
    );
    let bad = app
        .post("/api/records/guarantees")
        .json(json!({"date": "2026-10-03", "type": "bid", "project_id": p["id"], "status": "requested",
                     "issue_date": "2026-10-05", "expiry_date": "2026-10-01"}))
        .headers(h)
        .send();
    assert_eq!(bad.status, 422);
    let status = |v: Value| calc::expiry_status(&rec(v), 30, Some("2026-10-26"));
    assert_eq!(
        status(json!({"status": "issued", "expiry_date": "2026-11-10"})),
        "expiring"
    );
    assert_eq!(
        status(json!({"status": "issued", "expiry_date": "2026-10-25"})),
        "expired"
    );
    assert_eq!(
        status(json!({"status": "issued", "expiry_date": "2027-01-10"})),
        "ok"
    );
    assert_eq!(
        status(json!({"status": "released", "expiry_date": "2026-10-25"})),
        ""
    );
    // The request goes through the approval flow like the other documents.
    approve(&app, &people, "guarantees", &s["id"]);
}

// --------------------------------------------------------------------------- A.1.10–A.1.14 receivables, NPAR, client card, overview

/// `_invoice(client, h, p, d, due=None, payments=())`
fn invoice(
    app: &TestApp,
    h: &Headers,
    p: &Value,
    d: &str,
    due: Option<&str>,
    payments: Value,
) -> Value {
    let mut data = json!({"project_id": p["id"], "date": d, "status": "sent", "tax_pct": 11, "pph_pct": 2,
                          "items": [{"description": "Termin", "qty": 1, "unit_price": 10_000_000}], "payments": payments});
    if let Some(due) = due {
        data["due_date"] = json!(due);
    }
    post(app, h, "invoices", data)
}

#[test]
fn test_receivables_card_and_overview() {
    let app = TestApp::new();
    let people = people(&app);
    let (adm, mgr) = (&people.admin, &people.mgr);
    let (c, p, rate) = base(&app, mgr);
    post(
        &app,
        mgr,
        "contracts",
        json!({"number": "K-9", "kind": "contract", "project_id": p["id"], "date": "2025-02-01",
               "value": 111_000_000, "status": "signed"}),
    );
    post(
        &app,
        mgr,
        "contracts",
        json!({"number": "S-9", "kind": "subcontract", "project_id": p["id"], "date": "2025-02-02",
               "value": 20_000_000, "status": "signed"}),
    );
    // Each invoice: 10 M + 11 % VAT = 11.1 M; PPh 23 2 % of 10 M = 200,000 withheld → 10.9 M to collect.
    let a = invoice(&app, adm, &p, "2026-10-10", Some("2026-11-09"), json!([])); // not yet due, 16 days old
    let b = invoice(&app, adm, &p, "2026-08-01", Some("2026-08-31"), json!([])); // 56 days overdue, 86 days old
    let cc = invoice(&app, adm, &p, "2026-06-01", None, json!([])); // due 1 Jul (30 days), 117 overdue, 147 old → NPAR
    invoice(
        &app,
        adm,
        &p,
        "2026-03-01",
        Some("2026-03-31"),
        json!([{"date": "2026-03-20", "amount": 10_900_000}]),
    ); // paid in 19 days
    invoice(
        &app,
        adm,
        &p,
        "2026-04-01",
        Some("2026-05-01"),
        json!([{"date": "2026-05-21", "amount": 10_900_000}]),
    ); // paid late, 50 days
    post(
        &app,
        adm,
        "invoices",
        json!({"project_id": p["id"], "date": "2026-01-01", "status": "draft",
               "items": [{"description": "Draft", "qty": 1, "unit_price": 1_000_000}]}),
    ); // not a receivable
    let ar = app
        .get("/api/erp/commercial/receivables?as_of=2026-10-26")
        .headers(mgr)
        .send()
        .json();
    let buckets: Value = arr(&ar["buckets"])
        .iter()
        .map(|x| (str_of(&x["key"]), json!([x["amount"], x["count"]])))
        .collect::<serde_json::Map<String, Value>>()
        .into();
    assert_py_eq!(
        buckets,
        json!({"current": [10_900_000, 1], "d1_30": [0, 0], "d31_60": [10_900_000, 1], "d61_90": [0, 0],
               "over_90": [10_900_000, 1]})
    );
    let ages: Value = arr(&ar["age_buckets"])
        .iter()
        .map(|x| (str_of(&x["key"]), x["count"].clone()))
        .collect::<serde_json::Map<String, Value>>()
        .into();
    assert_py_eq!(
        ages,
        json!({"lt30": 1, "d30_90": 1, "d91_180": 1, "d181_360": 0, "over_360": 0})
    );
    assert!(
        num(&ar["totals"]["outstanding"]) == 32_700_000.0
            && num(&ar["totals"]["overdue"]) == 21_800_000.0
            && num(&ar["totals"]["npar"]) == 10_900_000.0
    );
    assert!(
        num(&ar["totals"]["invoiced"]) == 5.0 * 11_100_000.0
            && num(&ar["totals"]["paid"]) == 2.0 * 10_900_000.0
    );
    assert_eq!(pluck(&ar["npar"], "id"), [str_of(&cc["id"])]);
    assert!(ar["npar"][0]["owner"] == "npar" && num(&ar["npar"][0]["days_since_invoice"]) == 147.0);
    let owner_b = arr(&ar["invoices"])
        .iter()
        .find(|x| x["id"] == b["id"])
        .map(|x| x["owner"].clone());
    assert_eq!(owner_b, Some(json!("commercial")));
    // Indicative ECL with the example rates: not due 1 % × 10.9 M = 109,000; 56 days overdue 5 % = 545,000;
    // 117 days overdue (91–180) 25 % = 2,725,000 → 3,379,000 = 10.33 % of 32.7 M.
    assert!(num(&ar["totals"]["ecl"]) == 3_379_000.0 && num(&ar["ecl"]["coverage_pct"]) == 10.33);

    // Collection note by a manager (who cannot edit invoices otherwise).
    let notes_url = format!(
        "/api/erp/commercial/invoices/{}/collection-notes",
        str_of(&cc["id"])
    );
    let res = app
        .post(&notes_url)
        .json(json!({"date": "2026-10-26", "action": "npar", "note": "Diserahkan ke Komite NPAR", "next_date": "2026-11-02"}))
        .headers(mgr)
        .send();
    assert_eq!(res.status, 200, "{}", res.text());
    let body = res.json();
    assert!(
        body["collection_notes"][0]["by"] == "pm@example.com"
            && num(&body["outstanding"]) == 10_900_000.0
    );
    assert_eq!(
        app.put(&format!("/api/records/invoices/{}", str_of(&a["id"])))
            .json(json!({}))
            .headers(mgr)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.post(&notes_url)
            .json(json!({"action": "call", "note": "x"}))
            .headers(&people.gen)
            .send()
            .status,
        403
    );

    let card = app
        .get(&format!(
            "/api/erp/commercial/clients/{}/card?as_of=2026-10-26",
            str_of(&c["id"])
        ))
        .headers(&people.fin)
        .send()
        .json();
    let s = &card["stats"];
    assert!(num(&s["projects"]) == 1.0 && num(&s["contract_value"]) == 111_000_000.0); // the subcontract is not client revenue
    assert_eq!(num(&s["avg_days_to_pay"]), 34.5); // (19 + 50) / 2
                                                  // Fallen due: 2 paid (1 on time) + 2 open past due → 1 / 4 = 25 %.
    assert!(
        num(&s["on_time_rate_pct"]) == 25.0
            && num(&s["invoices_due"]) == 4.0
            && s["rating"] == "poor"
    );
    assert!(num(&s["npar"]) == 10_900_000.0 && num(&card["client"]["since_year"]) == 2025.0);
    assert_eq!(num(&card["projects"][0]["outstanding"]), 32_700_000.0);
    assert_py_eq!(
        card["services"],
        json!({"geotechnical": 1, "laboratory": 1})
    );
    assert!(card["invoices"][0]["last_note"].is_null() || card["invoices"][0]["id"] == cc["id"]);
    let recap = app
        .get("/api/erp/commercial/clients?as_of=2026-10-26")
        .headers(mgr)
        .send()
        .json();
    assert!(recap[0]["id"] == c["id"] && num(&recap[0]["npar"]) == 10_900_000.0);

    let pbd = post(&app, mgr, "pbd", pbd_data(&p, &rate, json!({})));
    approve(&app, &people, "pbd", &pbd["id"]);
    post(
        &app,
        mgr,
        "work_plans",
        json!({"date": "2026-10-10", "project_id": p["id"], "pbd_id": pbd["id"],
               "activities": [{"activity": "All", "start_week": 1, "end_week": 2, "weight_pct": 100}],
               "weeks": [{"week": 1, "budget_plan": 25_000_000, "realised": 20_000_000, "actual_pct": 40},
                         {"week": 2, "budget_plan": 25_000_000}]}),
    );
    let g = post(
        &app,
        mgr,
        "guarantees",
        json!({"date": "2026-10-03", "type": "performance", "project_id": p["id"], "amount": 5_000_000,
               "status": "issued", "expiry_date": "2026-11-10"}),
    );
    let ov = app
        .get("/api/erp/commercial/overview?as_of=2026-10-26")
        .headers(adm)
        .send()
        .json();
    assert_py_eq!(
        ov["pipeline"]["pbd"],
        json!({"approved": {"count": 1, "value": 70_500_000}})
    );
    assert_py_eq!(ov["pipeline"]["projects"], json!({"tender": 1}));
    assert!(
        num(&ov["contracts"]["value"]) == 111_000_000.0
            && num(&ov["contracts"]["by_kind"]["subcontract"]["value"]) == 20_000_000.0
    );
    assert!(num(&ov["receivables"]["npar"]) == 10_900_000.0 && arr(&ov["npar"]).len() == 1);
    let plan = &ov["projects_budget"][0];
    assert!(
        num(&plan["pbd_budget"]) == 50_000_000.0
            && num(&plan["realised"]) == 20_000_000.0
            && num(&plan["planned_pct"]) == 50.0
            && num(&plan["actual_pct"]) == 40.0
    );
    // BAC 50 M, PV 25 M, EV 20 M, AC 20 M → CPI 1.0, SPI 0.8; EAC = BAC.
    assert_py_eq!(
        json!([plan["cpi"], plan["spi"], plan["eac"], plan["vac"]]),
        json!([1.0, 0.8, 50_000_000, 0])
    );
    assert!(
        num(&ov["ecl"]["total"]) == 3_379_000.0
            && num(&ov["receivables"]["ecl"]) == 3_379_000.0
            && num(&ov["evm_warning_index"]) == 0.9
    );
    assert_py_eq!(
        ov["clients_by_province"],
        json!([{"key": "JT", "clients": 1, "projects": 1, "contract_value": 111_000_000,
                "label": "Jawa Tengah", "zone": "C"}])
    );
    let services: BTreeSet<String> = pluck(&ov["clients_by_service"], "key")
        .into_iter()
        .collect();
    assert_eq!(
        services,
        BTreeSet::from(["geotechnical".to_string(), "laboratory".to_string()])
    );
    assert!(
        ov["guarantees"]["expiring"][0]["id"] == g["id"]
            && num(&ov["guarantees"]["expiring"][0]["days"]) == 15.0
    );
    assert_eq!(num(&ov["cost_ratio"]["average_pct"]), 70.92);
    // Field staff do not see the commercial figures.
    assert_eq!(
        app.get("/api/erp/commercial/overview")
            .headers(&people.gen)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.get("/api/erp/commercial/receivables")
            .headers(&people.gen)
            .send()
            .status,
        403
    );
}

#[test]
fn test_pricing_config_defaults_and_settings() {
    let app = TestApp::new();
    let people = people(&app);
    let config = |h: &Headers| {
        app.get("/api/erp/commercial/config")
            .headers(h)
            .send()
            .json()
    };
    let cfg = config(&people.mgr);
    assert!(
        cfg["factors_source"] == "default"
            && arr(&cfg["factors"]).len() == 16
            && num(&cfg["max_cost_ratio_pct"]) == 75.0
    );
    let premiums: Vec<f64> = arr(&cfg["premiums"])
        .iter()
        .map(|x| num(&x["premium_pct"]))
        .collect();
    assert!(premiums == [5.0, 8.0, 11.0, 14.0, 17.0] && cfg["province_zone"]["BT"] == "A");
    let ecl: Vec<f64> = arr(&cfg["ecl_rates"])
        .iter()
        .map(|x| num(&x["rate_pct"]))
        .collect();
    assert!(cfg["ecl_source"] == "default" && ecl == [1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0]);
    assert!(
        num(&cfg["evm_warning_index"]) == 0.9 && num(&cfg["consultancy_direct_max_pct"]) == 40.0
    );
    assert_py_eq!(cfg["ahsp_indirect_pct"], json!([10, 15]));
    post_status(
        &app,
        &people.admin,
        "settings",
        json!({
            "company_name": "Perusahaan Uji", "max_cost_ratio_pct": 65, "default_margin_pct": 25,
            "evm_warning_index": 0.85, "ecl_rates": [{"bucket": "over_360", "rate_pct": 80}],
            "difficulty_factors": [{"key": "zone", "factor": "Region zone", "weight": 1}, {"factor": "Access", "weight": 1}],
            "risk_premium_table": [{"index": 1, "premium_pct": 4}],
            "approval_limits": [{"up_to": 1_000_000, "level": "Manager"}, {"level": "Director"}]}),
        201,
    );
    let cfg = config(&people.mgr);
    assert!(
        cfg["factors_source"] == "settings" && pluck(&cfg["factors"], "key") == ["zone", "access"]
    );
    assert!(
        num(&cfg["premiums"][0]["premium_pct"]) == 4.0 && num(&cfg["default_margin_pct"]) == 25.0
    );
    let ecl_rates = arr(&cfg["ecl_rates"]);
    assert!(
        num(&cfg["evm_warning_index"]) == 0.85
            && cfg["ecl_source"] == "settings"
            && num(&ecl_rates[ecl_rates.len() - 1]["rate_pct"]) == 80.0
    );
    let settings_id = str_of(
        &app.get("/api/records/settings")
            .headers(&people.admin)
            .send()
            .json()[0]["id"],
    );
    let bad = app
        .put(&format!("/api/records/settings/{settings_id}"))
        .json(json!({"company_name": "Perusahaan Uji", "evm_warning_index": 1.5}))
        .headers(&people.admin)
        .send();
    assert_eq!(bad.status, 422); // the threshold is an index between 0.5 and 1
    let (_, p, _rate) = base(&app, &people.mgr);
    // Zone C scores 1, access 1 → index 1 → 4 %; margin 25 % by default; bid above 1 M → "Director".
    let pbd = post(
        &app,
        &people.mgr,
        "pbd",
        json!({"date": "2026-10-01", "project_id": p["id"], "difficulty": [{"key": "access", "score": 1}],
               "costs": [{"section": "other", "description": "x", "qty": 1, "unit_cost": 1_000_000}]}),
    );
    assert!(
        num(&pbd["risk_premium_pct"]) == 4.0
            && num(&pbd["margin_pct"]) == 25.0
            && num(&pbd["bid_price"]) == 1_290_000.0
    );
    assert!(pbd["approval_level"] == "Director" && num(&pbd["max_cost_ratio_pct"]) == 65.0);
    assert_eq!(
        app.get("/api/erp/commercial/config")
            .headers(&people.gen)
            .send()
            .status,
        403
    );
    let limits = rec(json!({"approval_limits": [{"up_to": 1_000_000, "level": "Manager"}]}));
    assert_eq!(
        calc::approval_level(Some(500_000.0), Some(&limits)),
        "Manager"
    );
    assert_eq!(calc::approval_level(Some(3e9), None), "Approvers 1 and 2");
    assert_eq!(calc::approval_level(Some(2e10), None), "Approvers 1 to 4");
}

#[test]
fn test_pbd_government_cost_reference() {
    let app = TestApp::new();
    let people = people(&app);
    let h = &people.mgr;
    let (_, p, rate) = base(&app, h);
    // AHSP: risk 11 % + margin 30 % = 41 % of the ABP, above the 10–15 % of Permen PUPR 8/2023 Art. 11(3).
    let pbd = post(
        &app,
        h,
        "pbd",
        pbd_data(&p, &rate, json!({"cost_reference": "ahsp"})),
    );
    assert!(num(&pbd["indirect_pct"]) == 41.0 && num(&pbd["bid_price"]) == 70_500_000.0);
    assert!(arr(&pbd["checks"])
        .iter()
        .any(|x| x["level"] == "warn" && str_of(&x["text"]).contains("Art. 11(3)")));
    let vals = values(&pbd["result"]["values"]);
    assert_eq!(
        num(&vals["ABP + 15% indirect cost (AHSP reference)"]),
        57_500_000.0
    ); // 50 M × 1.15
       // 0 % + 12 % sits inside the range: no remark; 0 % + 8 % is below it.
    let ok = post(
        &app,
        h,
        "pbd",
        pbd_data(
            &p,
            &rate,
            json!({"cost_reference": "ahsp", "risk_pct_override": 0, "margin_pct": 12}),
        ),
    );
    assert!(
        num(&ok["indirect_pct"]) == 12.0
            && !texts(&ok["checks"])
                .iter()
                .any(|x| x.contains("Art. 11(3)"))
    );
    let low = post(
        &app,
        h,
        "pbd",
        pbd_data(
            &p,
            &rate,
            json!({"cost_reference": "ahsp", "risk_pct_override": 0, "margin_pct": 8}),
        ),
    );
    assert!(arr(&low["checks"])
        .iter()
        .any(|x| x["level"] == "info" && str_of(&x["text"]).contains("below the 10–15%")));
    // Consultancy without personnel lines: non-personnel = 50 M / 70.5 M = 70.92 % of the bid.
    let cons = post(
        &app,
        h,
        "pbd",
        pbd_data(&p, &rate, json!({"cost_reference": "consultancy"})),
    );
    let t = texts(&cons["checks"]);
    assert!(
        t.iter().any(|x| x.contains("personnel (labour) lines"))
            && t.iter().any(|x| x.contains("INKINDO 2025"))
    );
    assert_eq!(
        num(&values(&cons["result"]["values"])["Non-personnel cost (% of the bid price)"]),
        70.92
    );
    // Personnel 30 M + equipment 10 M, margin 50 %: bid 60 M, non-personnel 10 / 60 = 16.67 % → no remark.
    let cons2 = post(
        &app,
        h,
        "pbd",
        json!({"date": "2026-10-01", "project_id": p["id"], "cost_reference": "consultancy",
               "risk_pct_override": 0, "margin_pct": 50, "costs": [
                   {"section": "labour", "description": "Geotechnical engineer", "qty": 3, "unit_cost": 10_000_000},
                   {"section": "equipment", "description": "Rig rental", "qty": 1, "unit_cost": 10_000_000}]}),
    );
    assert!(
        num(&cons2["bid_price"]) == 60_000_000.0
            && !texts(&cons2["checks"])
                .iter()
                .any(|x| x.contains("INKINDO"))
    );
    assert_eq!(
        num(&values(&cons2["result"]["values"])["Non-personnel cost (% of the bid price)"]),
        16.67
    );
    // A government client without a reference gets a reminder; a private client does not.
    let gov = post(
        &app,
        h,
        "clients",
        json!({"name": "Dinas Uji", "type": "government"}),
    );
    let gp = post(
        &app,
        h,
        "projects",
        json!({"code": "P-G", "name": "Proyek Pemerintah", "client_id": gov["id"], "status": "tender"}),
    );
    let g = post(&app, h, "pbd", pbd_data(&gp, &rate, json!({})));
    assert!(texts(&g["checks"])
        .iter()
        .any(|x| x.contains("Government client")));
    assert!(!texts(&pbd["checks"])
        .iter()
        .any(|x| x.contains("Government client")));
}
