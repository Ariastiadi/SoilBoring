//! Ports of the direct-call tests of `backend/tests/test_erp_work.py`. Expected values are worked
//! out by hand in the comments there.

use super::*;

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// A Monday.
fn today_() -> NaiveDate {
    date(2026, 10, 26)
}

fn rec(v: Value) -> Record {
    match v {
        Value::Object(m) => m,
        _ => Record::new(),
    }
}

fn texts(warnings: &Value) -> Vec<String> {
    warnings
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn working_and_calendar_days() {
    let mon = date(2026, 10, 5);
    assert_eq!(add_days(mon, 5, "working"), date(2026, 10, 12));
    assert_eq!(add_days(mon, 14, "working"), date(2026, 10, 23));
    assert_eq!(add_days(mon, 14, "calendar"), date(2026, 10, 19));
    // Received on a Saturday: the first working day counted is Monday.
    assert_eq!(
        add_days(date(2026, 10, 10), 1, "working"),
        date(2026, 10, 12)
    );
    assert_eq!(days_between(mon, date(2026, 10, 16), "working"), 9);
    assert_eq!(days_between(date(2026, 10, 16), mon, "working"), -9);
    assert_eq!(days_between(mon, date(2026, 10, 28), "working"), 17);
    assert_eq!(days_between(mon, date(2026, 10, 28), "calendar"), 23);
    for n in 0..40 {
        assert_eq!(days_between(mon, add_days(mon, n, "working"), "working"), n);
    }
}

#[test]
fn test_categories_and_sla() {
    let cfg = Settings::default();
    assert_eq!(test_category("atterberg"), "index");
    assert_eq!(test_category("triaxial_cu"), "triaxial");
    assert_eq!(test_category("consolidation"), "consolidation");
    assert_eq!(test_category("triaxial_cd_rock"), "triaxial");
    assert_eq!(test_category("soil_ph"), "chemical");
    assert_eq!(test_category("sulfate_content"), "chemical");
    assert_eq!(test_category("pinhole"), "other");
    assert_eq!(sla_days("moisture", &cfg), 5);
    assert_eq!(sla_days("triaxial", &cfg), 14);
    assert_eq!(sla_days("consolidation", &cfg), 21);
    assert_eq!(sla_days("pinhole", &cfg), 10);
}

#[test]
fn standard_task_plan_dates() {
    let project = rec(json!({"start_date": "2026-11-02", "end_date": "2026-12-31",
                             "services": ["geotechnical"], "leader": "pm@example.com"}));
    let plan = standard_task_plan(&project, None);
    let phases: Vec<&str> = plan.iter().map(|p| p["phase"].as_str().unwrap()).collect();
    assert_eq!(
        phases,
        [
            "reconnaissance",
            "mobilisation",
            "field_data",
            "processing",
            "analysis",
            "report",
            "demobilisation"
        ]
    );
    let get = |phase: &str| plan.iter().find(|p| p["phase"] == phase).unwrap();
    let dates = |phase: &str| {
        (
            get(phase)["start_date"].as_str().unwrap().to_string(),
            get(phase)["due_date"].as_str().unwrap().to_string(),
        )
    };
    assert_eq!(
        dates("reconnaissance"),
        ("2026-11-02".into(), "2026-11-05".into())
    );
    assert_eq!(
        dates("field_data"),
        ("2026-11-08".into(), "2026-12-04".into())
    );
    assert_eq!(get("report")["due_date"], "2026-12-31");
    assert_eq!(
        dates("demobilisation"),
        ("2026-12-04".into(), "2026-12-09".into())
    );
    assert_eq!(
        get("mobilisation")["title"],
        "Mobilisation – Geotechnical drilling"
    );
    assert_eq!(get("mobilisation")["assignee"], "pm@example.com");
    assert_eq!(
        get("mobilisation")["checklist"].as_array().unwrap().len(),
        3
    );
    assert_eq!(get("mobilisation")["sequence"], json!(2));
    // Laboratory only: processing and report. No end date: a 60-day period.
    let lab = standard_task_plan(
        &rec(json!({"start_date": "2026-11-02", "services": ["laboratory"]})),
        None,
    );
    let phases: Vec<&str> = lab.iter().map(|p| p["phase"].as_str().unwrap()).collect();
    assert_eq!(phases, ["processing", "report"]);
    assert_eq!(lab[1]["due_date"], "2027-01-01");
    assert_eq!(lab[1]["template_key"], "laboratory:report");
}

#[test]
fn deployment_figures_hand_checked() {
    let cfg = Settings::default();
    let r = json!({"deploy_start": "2026-10-01", "deploy_end": "2026-10-31", "daily_rate": 350000,
                   "medical_expiry": "2026-11-05", "induction_date": "2025-10-20", "emergency_phone": "0812"});
    let f = deployment_figures(&rec(r.clone()), today_(), &cfg);
    assert_eq!(f["deployment_status"], "on_site");
    assert_eq!(f["man_days"], json!(26.0));
    assert_eq!(f["planned_man_days"], json!(31.0));
    assert_eq!(f["cost_to_date"], json!(9_100_000.0));
    assert_eq!(f["medical_state"], "expiring");
    assert_eq!(f["induction_state"], "expired");
    assert_eq!(f["compliance"], "expired");
    assert_eq!(f["induction_valid_until"], "2026-10-20");
    assert_eq!(
        texts(&f["warnings"]),
        [
            "Medical clearance expires on {date}",
            "Safety induction expired on {date}: repeat it before work"
        ]
    );
    let with = |changes: Value| {
        let mut m = rec(r.clone());
        for (k, v) in rec(changes) {
            m.insert(k, v);
        }
        deployment_figures(&m, today_(), &cfg)
    };
    // Planned (starts later): no man-days yet.
    assert_eq!(
        with(json!({"deploy_start": "2026-11-01", "deploy_end": null}))["man_days"],
        json!(0.0)
    );
    // Finished: counted to the end, documents no longer checked.
    let done = with(json!({"deploy_start": "2026-09-01", "deploy_end": "2026-09-10"}));
    assert_eq!(done["deployment_status"], "finished");
    assert_eq!(done["man_days"], json!(10.0));
    assert_eq!(done["compliance"], "ok");
    assert_eq!(done["warnings"], json!([]));
    // Medical ending before the deployment does.
    let late = with(
        json!({"medical_expiry": "2026-12-15", "deploy_end": "2026-12-31", "induction_date": "2026-09-01"}),
    );
    assert_eq!(
        texts(&late["warnings"]),
        ["Medical clearance ends on {date}, before the deployment ends"]
    );
}

#[test]
fn order_state_hand_checked() {
    let cfg = Settings::default();
    let (a, b) = ("a".repeat(16), "b".repeat(16));
    let mut tests: Tests = IndexMap::new();
    tests.insert(
        a.clone(),
        rec(json!({"id": a, "test_type": "moisture", "status": "done", "authorised": true})),
    );
    tests.insert(
        b.clone(),
        rec(json!({"id": b, "test_type": "triaxial", "status": "testing"})),
    );
    let order =
        rec(json!({"received": "2026-10-05", "tests": [{"lab_test_id": a}, {"lab_test_id": b}]}));
    let s = order_state(&order, &tests, &cfg, today_());
    // Slowest test: triaxial, 14 working days -> due Fri 23 Oct. Progress (1.0 + 0.5) / 2 = 75 %.
    assert_eq!(s["sla_days"], json!(14.0));
    assert_eq!(s["due_date"], "2026-10-23");
    assert_eq!(s["progress_pct"], json!(75.0));
    assert_eq!(s["status"], "in_testing");
    // As of Mon 26 Oct it is one working day late.
    assert_eq!(s["overdue"], json!(true));
    assert_eq!(s["days_late"], json!(1.0));
    assert_eq!(s["days_left"], json!(-1.0));
    assert_eq!(
        s["by_category"],
        json!({"index": {"tests": 1, "done": 1, "authorised": 1},
               "triaxial": {"tests": 1, "done": 0, "authorised": 0}})
    );
    // Calendar days: 5 + 14 = 19 Oct.
    let calendar = Settings {
        lab_sla_basis: "calendar".into(),
        ..Settings::default()
    };
    assert_eq!(
        order_state(&order, &tests, &calendar, today_())["due_date"],
        "2026-10-19"
    );
    tests[&b].insert("status".into(), json!("done"));
    assert_eq!(
        order_state(&order, &tests, &cfg, today_())["status"],
        "awaiting_review"
    );
    tests[&b].insert("authorised".into(), json!(true));
    assert_eq!(
        order_state(&order, &tests, &cfg, today_())["status"],
        "ready"
    );
    // Reported Wed 28 Oct: turnaround 17 working days, late.
    let mut reported = order.clone();
    reported.insert("reported_on".into(), json!("2026-10-28"));
    let rep = order_state(&reported, &tests, &cfg, today_());
    assert_eq!(rep["status"], "reported");
    assert_eq!(rep["turnaround_days"], json!(17.0));
    assert_eq!(rep["on_time"], "no");
    assert_eq!(rep["overdue"], json!(false));
    // An agreed due date overrides the targets.
    let mut agreed = order.clone();
    agreed.insert("agreed_due".into(), json!("2026-11-30"));
    assert_eq!(
        order_state(&agreed, &tests, &cfg, today_())["due_date"],
        "2026-11-30"
    );
}

#[test]
fn lab_kpis_hand_checked() {
    let states: Vec<Record> = [
        json!({"status": "reported", "turnaround_days": 17, "on_time": "no", "reported_on": "2026-10-28", "overdue": false}),
        json!({"status": "reported", "turnaround_days": 9, "on_time": "yes", "reported_on": "2026-09-16", "overdue": false}),
        json!({"status": "reported", "turnaround_days": 40, "on_time": "no", "reported_on": "2024-01-10", "overdue": false}),
        json!({"status": "awaiting_review", "overdue": true}),
        json!({"status": "in_testing", "overdue": false}),
        json!({"status": "cancelled", "overdue": false}),
    ]
    .into_iter()
    .map(rec)
    .collect();
    let k = lab_kpis(&states, today_(), 12);
    // (17 + 9) / 2 = 13.0 days; 1 of 2 on time = 50 %.
    assert_eq!(k["average_turnaround_days"], json!(13.0));
    assert_eq!(k["on_time_pct"], json!(50.0));
    assert_eq!(k["reported"], json!(2));
    assert_eq!(k["open"], json!(2));
    assert_eq!(k["overdue"], json!(1));
    assert_eq!(k["awaiting_review"], json!(1));
    assert_eq!(k["in_testing"], json!(1));
    assert_eq!(k["period_months"], json!(12));
}

#[test]
fn helpers_match_python() {
    assert_eq!(add_months(date(2026, 1, 31), 1), date(2026, 2, 28));
    assert_eq!(add_months(date(2026, 10, 26), -12), date(2025, 10, 26));
    assert_eq!(add_months(date(2024, 2, 29), 12), date(2025, 2, 28));
    assert_eq!(iso_date("2026-10-05"), Some(date(2026, 10, 5)));
    assert_eq!(iso_date("20261005"), Some(date(2026, 10, 5)));
    assert_eq!(iso_date("2026-W41-1"), Some(date(2026, 10, 5)));
    assert_eq!(iso_date("2026W41"), Some(date(2026, 10, 5)));
    assert_eq!(iso_date("05/10/2026"), None);
    assert_eq!(iso_date("2026-02-30"), None);
    assert_eq!(
        day_of(Some(&json!("2026-10-05T12:00:00"))),
        Some(date(2026, 10, 5))
    );
    assert_eq!(day_of(Some(&json!(""))), None);
    assert_eq!(round_half_up(2.5), 3);
    assert_eq!(round_half_up(-2.5), -3);
    assert_eq!(round_half_up(36.58), 37);
    assert_eq!(n(Some(&json!(" 1_0 "))), 10.0);
    assert_eq!(n(Some(&json!("x"))), 0.0);
    assert_eq!(n(Some(&json!(true))), 1.0);
    assert_eq!(opt_num(Some(&json!(""))), None);
}

#[test]
fn locks_and_submission_steps() {
    let draft = rec(json!({"sub_status": "draft", "created_by": "a@example.com"}));
    assert_eq!(submission_lock(&draft, "", "delete").unwrap(), None);
    let sent = rec(json!({"sub_status": "submitted", "created_by": "a@example.com"}));
    assert!(submission_lock(&sent, "", "delete").unwrap().is_some());
    assert!(submission_lock(&sent, "general", "edit").unwrap().is_some());
    let returned = rec(json!({"sub_status": "returned"}));
    assert_eq!(submission_lock(&returned, "general", "edit").unwrap(), None);
    assert!(is_recipient(&draft, "manager") && !is_recipient(&draft, "lab"));
    let with_samples = rec(json!({"samples_included": true}));
    assert!(is_recipient(&with_samples, "lab"));
    assert_eq!(
        package_size(&rec(
            json!({"boreholes": [{}], "daily_report_id": "x", "files": [{}, {}]})
        )),
        4
    );
}

#[test]
fn task_order_overdue_first() {
    let mut rows: Vec<Record> = [
        json!({"title": "done", "status": "done", "due_date": "2020-01-01"}),
        json!({"title": "later", "status": "todo", "due_date": "2099-01-10"}),
        json!({"title": "late", "status": "todo", "due_date": "2020-01-10", "overdue": true}),
        json!({"title": "none", "status": "todo"}),
    ]
    .into_iter()
    .map(rec)
    .collect();
    rows.sort_by(task_order);
    let titles: Vec<&str> = rows.iter().map(|r| r["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["late", "later", "none", "done"]);
    let t = rec(json!({"due_date": "2026-10-20", "status": "todo", "project_id": "p"}));
    assert!(task_overdue(&t, today_()));
    let view = task_view(&t, today_(), &IndexMap::new());
    assert_eq!(view["days_left"], json!(-6));
    assert_eq!(view["project_code"], "");
}
