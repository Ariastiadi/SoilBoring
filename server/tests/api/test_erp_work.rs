//! Port of `backend/tests/test_erp_work.py`: work coordination: project tasks with phase
//! templates, field submissions, the crew roster and laboratory work orders with turnaround.
//! Expected values are worked out by hand in the comments.
//!
//! The pure calculations of that file (`test_working_and_calendar_days`,
//! `test_test_categories_and_sla`, `test_standard_task_plan_dates`, `test_deployment_figures`,
//! `test_order_state_hand_checked`, `test_lab_kpis`) are unit tests in
//! `src/erp_work_tests.rs`.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::common::*;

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

/// `_put(client, entity, record, changes, headers, status=200)`
fn put(app: &TestApp, entity: &str, record: &Value, changes: Value, headers: &Headers) -> Value {
    let mut body = record.clone();
    if let Value::Object(map) = &mut body {
        for key in ["id", "created_at", "created_by", "updated_at", "updated_by"] {
            map.shift_remove(key);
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

/// `_project(client, headers, **extra)`
fn project(app: &TestApp, headers: &Headers, extra: Value) -> Value {
    let c = post(
        app,
        "clients",
        json!({"name": "PT Contoh Geoteknik", "type": "private"}),
        headers,
    );
    let data = merged(
        &json!({"code": "WRK-1", "name": "Proyek Contoh", "client_id": c["id"], "status": "tender",
                "services": ["geotechnical"], "start_date": "2026-11-02", "end_date": "2026-12-31"}),
        extra,
    );
    post(app, "projects", data, headers)
}

/// `_tasks(client, headers, project_id)`
fn tasks(app: &TestApp, headers: &Headers, project_id: &Value) -> Value {
    let res = app
        .get(&format!(
            "/api/records/tasks?project_id={}",
            str_of(project_id)
        ))
        .headers(headers)
        .send();
    assert_eq!(res.status, 200);
    res.json()
}

fn items(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn len(v: &Value) -> usize {
    v.as_array().map(Vec::len).unwrap_or(0)
}

fn today_iso() -> String {
    soilboring_server::erp_work::today()
        .format("%Y-%m-%d")
        .to_string()
}

// --------------------------------------------------------------------------- project tasks

#[test]
fn test_project_contract_creates_tasks_once() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let p = project(
        &app,
        &admin_headers,
        json!({"services": ["geotechnical", "laboratory"]}),
    );
    assert_eq!(tasks(&app, &admin_headers, &p["id"]), json!([]));
    let p = put(
        &app,
        "projects",
        &p,
        json!({"status": "contract"}),
        &admin_headers,
    );
    let list = tasks(&app, &admin_headers, &p["id"]);
    assert_eq!(len(&list), 7 + 2);
    let keys: BTreeSet<String> = pluck(&list, "template_key").into_iter().collect();
    assert!(keys.contains("geotechnical:field_data") && keys.contains("laboratory:report"));
    // Ongoing after contract, the button and a later re-entry never duplicate.
    let p = put(
        &app,
        "projects",
        &p,
        json!({"status": "ongoing"}),
        &admin_headers,
    );
    let url = format!("/api/erp/work/projects/{}/standard-tasks", str_of(&p["id"]));
    let res = app.post(&url).headers(&admin_headers).send();
    assert_eq!(res.status, 200);
    assert_py_eq!(res.json(), json!({"created": 0, "skipped": 9}));
    let p = put(
        &app,
        "projects",
        &p,
        json!({"status": "reporting"}),
        &admin_headers,
    );
    put(
        &app,
        "projects",
        &p,
        json!({"status": "ongoing"}),
        &admin_headers,
    );
    assert_eq!(len(&tasks(&app, &admin_headers, &p["id"])), 9);
    // A service added later: only its tasks are created; the preview marks what exists.
    let p = app
        .get(&format!("/api/records/projects/{}", str_of(&p["id"])))
        .headers(&admin_headers)
        .send()
        .json();
    let p = put(
        &app,
        "projects",
        &p,
        json!({"services": ["geotechnical", "laboratory", "cpt"]}),
        &admin_headers,
    );
    let url = format!("/api/erp/work/projects/{}/standard-tasks", str_of(&p["id"]));
    let preview = app.get(&url).headers(&admin_headers).send().json();
    assert_eq!(
        items(&preview)
            .iter()
            .filter(|x| x["exists"] != true)
            .count(),
        7
    );
    assert_py_eq!(
        app.post(&url).headers(&admin_headers).send().json(),
        json!({"created": 7, "skipped": 9})
    );
    // Field staff cannot create the standard tasks.
    let worker = h(&app, "field1@example.com", "general");
    assert_eq!(app.post(&url).headers(&worker).send().status, 403);
}

#[test]
fn test_new_project_created_ongoing_gets_tasks() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let p = project(
        &app,
        &admin_headers,
        json!({"status": "ongoing", "services": ["analysis"]}),
    );
    let list = tasks(&app, &admin_headers, &p["id"]);
    let mut phases = pluck(&list, "phase");
    phases.sort();
    assert_eq!(phases, ["analysis", "report"]);
    assert!(items(&list)
        .iter()
        .all(|t| t["created_by"] == "admin@example.com" && t["status"] == "todo"));
}

#[test]
fn test_project_delete_removes_untouched_standard_tasks() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let p = project(&app, &admin_headers, json!({"status": "ongoing"}));
    assert_eq!(len(&tasks(&app, &admin_headers, &p["id"])), 7);
    assert_eq!(
        app.delete(&format!("/api/records/projects/{}", str_of(&p["id"])))
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.get("/api/records/tasks")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );
    // Once someone works on a task, the project keeps it and cannot be deleted.
    let p = post(
        &app,
        "projects",
        json!({"code": "WRK-9", "name": "Proyek Sembilan", "client_id": p["client_id"], "status": "ongoing"}),
        &admin_headers,
    );
    let t = tasks(&app, &admin_headers, &p["id"])[0].clone();
    app.post(&format!("/api/erp/work/tasks/{}/status", str_of(&t["id"])))
        .json(json!({"status": "in_progress"}))
        .headers(&admin_headers)
        .send();
    let res = app
        .delete(&format!("/api/records/projects/{}", str_of(&p["id"])))
        .headers(&admin_headers)
        .send();
    assert!(res.status == 409 && res.detail().contains("Task"));
    assert_eq!(len(&tasks(&app, &admin_headers, &p["id"])), 7);
}

#[test]
fn test_task_status_by_assignee_and_permissions() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let worker = h(&app, "field1@example.com", "general");
    let other = h(&app, "field2@example.com", "general");
    let p = project(&app, &admin_headers, json!({}));
    let t = post(
        &app,
        "tasks",
        json!({"title": "Bor BH-01", "project_id": p["id"], "assignee": "field1@example.com", "due_date": "2026-10-20",
               "checklist": [{"item": "Rig set up"}, {"item": "SPT every 2 m"}]}),
        &admin_headers,
    );
    assert!(
        t["status"] == "todo" && num(&t["checklist_pct"]) == 0.0 && t["history"][0]["to"] == "todo"
    );
    let tid = str_of(&t["id"]);
    // The assignee cannot edit the task itself (created by the manager) but can change its status and ticks.
    assert_eq!(
        app.put(&format!("/api/records/tasks/{tid}"))
            .json(json!({"title": "x", "project_id": p["id"]}))
            .headers(&worker)
            .send()
            .status,
        403
    );
    let status_url = format!("/api/erp/work/tasks/{tid}/status");
    let set =
        |body: Value, headers: &Headers| app.post(&status_url).json(body).headers(headers).send();
    let res = set(
        json!({"status": "blocked", "note": "Akses lokasi banjir"}),
        &worker,
    );
    assert_eq!(res.status, 200, "{}", res.text());
    let body = res.json();
    assert!(
        body["blocked_reason"] == "Akses lokasi banjir"
            && body["history"].as_array().unwrap().last().unwrap()["by"] == "field1@example.com"
    );
    // Someone else's field user cannot.
    assert_eq!(set(json!({"status": "done"}), &other).status, 403);
    // Done with one item open: completed today, flagged.
    let done = set(
        json!({"status": "done", "checklist": [true, false]}),
        &worker,
    )
    .json();
    assert!(
        done["completed_at"] == today_iso().as_str()
            && num(&done["checklist_pct"]) == 50.0
            && done["blocked_reason"] == ""
    );
    assert_eq!(
        done["warnings"][0]["text"],
        "{n} checklist items are not ticked"
    );
    assert_eq!(
        set(json!({"status": "done", "checklist": [true]}), &worker).status,
        422
    );
    assert_eq!(set(json!({"status": "finished"}), &worker).status, 422);
    // Reopened: the completion date is cleared.
    let again = set(json!({"status": "in_progress"}), &worker).json();
    assert!(
        again["completed_at"] == ""
            && pluck(&again["history"], "to") == ["todo", "blocked", "done", "in_progress"]
    );
    // Due before start is refused.
    assert_eq!(
        app.post("/api/records/tasks")
            .json(json!({"title": "x", "project_id": p["id"], "start_date": "2026-10-10", "due_date": "2026-10-01"}))
            .headers(&admin_headers)
            .send()
            .status,
        422
    );
}

#[test]
fn test_my_tasks_overdue_first_and_summary() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    h(&app, "field1@example.com", "general");
    let worker = app.login_headers("field1@example.com", "correct-horse-1");
    let p = project(&app, &admin_headers, json!({}));
    let base = json!({"project_id": p["id"], "assignee": "field1@example.com"});
    post(
        &app,
        "tasks",
        merged(&base, json!({"title": "Later", "due_date": "2099-01-10"})),
        &admin_headers,
    );
    post(
        &app,
        "tasks",
        merged(&base, json!({"title": "Late", "due_date": "2020-01-10"})),
        &admin_headers,
    );
    post(
        &app,
        "tasks",
        merged(
            &base,
            json!({"title": "Done late", "due_date": "2020-01-01", "status": "done"}),
        ),
        &admin_headers,
    );
    post(
        &app,
        "tasks",
        json!({"project_id": p["id"], "title": "Someone else", "assignee": "x@example.com", "due_date": "2020-01-01"}),
        &admin_headers,
    );
    let mine = app
        .get("/api/erp/work/my-tasks")
        .headers(&worker)
        .send()
        .json();
    assert_eq!(pluck(&mine, "title"), ["Late", "Later", "Done late"]);
    assert!(
        mine[0]["overdue"] == true
            && mine[2]["overdue"] != true
            && mine[0]["project_code"] == "WRK-1"
    );
    let s = app
        .get("/api/erp/work/summary")
        .headers(&worker)
        .send()
        .json();
    assert!(num(&s["tasks_open"]) == 2.0 && num(&s["tasks_overdue"]) == 1.0);
    assert_eq!(s.get("lab_overdue"), Some(&Value::Null));
    assert_eq!(s.get("roster_warnings"), Some(&Value::Null));
}

// --------------------------------------------------------------------------- field submissions

/// `{k: v for k, v in s.items() if not k.startswith("_")}`
fn public_fields(record: &Value) -> Value {
    match record {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[test]
fn test_field_submission_flow() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let worker = h(&app, "field1@example.com", "general");
    let other = h(&app, "field2@example.com", "general");
    let manager = h(&app, "pm@example.com", "manager");
    let lab = h(&app, "lab1@example.com", "lab");
    let p = project(&app, &admin_headers, json!({"status": "ongoing"}));
    let dr = post(
        &app,
        "field_activities",
        json!({"code": "DR-2026-10-26", "type": "general", "method": "daily_report", "project_id": p["id"],
               "date": "2026-10-26"}),
        &worker,
    );
    let ws = post(
        &app,
        "field_activities",
        json!({"code": "PLT-1", "type": "geotechnical", "method": "plt", "project_id": p["id"],
               "date": "2026-10-25"}),
        &worker,
    );
    let s = post(
        &app,
        "field_submissions",
        json!({"date": "2026-10-26", "project_id": p["id"], "daily_report_id": dr["id"],
               "worksheets": [{"activity_id": ws["id"]}], "boreholes": [{"borehole_id": "BH-01"}]}),
        &worker,
    );
    assert!(
        str_of(&s["number"]).starts_with("FS-")
            && s["sub_status"] == "draft"
            && num(&s["item_count"]) == 3.0
            && s["recipients"] == "office"
    );
    assert_eq!(
        pluck(&s["warnings"], "text"),
        ["{code} is dated {date}, not the day of this package"]
    );
    let sid = str_of(&s["id"]);
    // Other field users do not see it; the office sees nothing to do until it is sent.
    assert_eq!(
        app.get(&format!("/api/records/field_submissions/{sid}"))
            .headers(&other)
            .send()
            .status,
        404
    );
    assert_eq!(
        app.get("/api/erp/work/submissions/inbox")
            .headers(&manager)
            .send()
            .json(),
        json!([])
    );
    let act_url = format!("/api/erp/work/submissions/{sid}/act");
    let act = |h: &Headers, action: &str, note: &str| {
        app.post(&act_url)
            .json(json!({"action": action, "note": note}))
            .headers(h)
            .send()
    };
    assert_eq!(act(&manager, "acknowledge", "").status, 409);
    let sent = act(&worker, "submit", "").json();
    assert!(
        sent["sub_status"] == "submitted"
            && sent["_actions"] == json!([])
            && sent["_can_edit"] != true
    );
    // Locked once sent: no edits, no deletion.
    assert_eq!(
        app.put(&format!("/api/records/field_submissions/{sid}"))
            .json(merged(&public_fields(&s), json!({"note": "x"})))
            .headers(&worker)
            .send()
            .status,
        409
    );
    assert_eq!(
        app.delete(&format!("/api/records/field_submissions/{sid}"))
            .headers(&worker)
            .send()
            .status,
        409
    );
    // Without samples the laboratory is not a recipient.
    assert!([404, 409].contains(&act(&lab, "acknowledge", "").status));
    let inbox = app
        .get("/api/erp/work/submissions/inbox")
        .headers(&manager)
        .send()
        .json();
    assert!(pluck(&inbox, "state") == ["submitted"] && num(&inbox[0]["items"]) == 3.0);
    assert_eq!(
        num(&app
            .get("/api/erp/work/summary")
            .headers(&manager)
            .send()
            .json()["submissions_waiting"]),
        1.0
    );
    assert_eq!(act(&worker, "acknowledge", "").status, 409);
    assert_eq!(
        act(&manager, "acknowledge", "").json()["sub_status"],
        "acknowledged"
    );
    assert_eq!(act(&manager, "return", "").status, 409); // a note is needed
    let back = act(&manager, "return", "Log BH-01 belum ada deskripsi").json();
    assert_eq!(back["sub_status"], "returned");
    // Returned: the sender sees it waiting, can correct and send again.
    assert_eq!(
        pluck(
            &app.get("/api/erp/work/submissions/inbox")
                .headers(&worker)
                .send()
                .json(),
            "note"
        ),
        ["Log BH-01 belum ada deskripsi"]
    );
    let fixed = put(
        &app,
        "field_submissions",
        &back,
        json!({"samples_included": true, "sample_count": 4}),
        &worker,
    );
    assert_eq!(fixed["recipients"], "office_lab");
    assert_eq!(
        num(&act(&worker, "submit", "").json()["resubmissions"]),
        1.0
    );
    // With samples the laboratory receives it too and can take it through.
    let lab_inbox = app
        .get("/api/erp/work/submissions/inbox")
        .headers(&lab)
        .send()
        .json();
    assert_eq!(
        items(&lab_inbox)
            .iter()
            .map(|i| i["samples"].clone())
            .collect::<Vec<_>>(),
        [json!(true)]
    );
    assert_eq!(act(&lab, "process", "").json()["sub_status"], "processing");
    let fin = act(&manager, "done", "").json();
    assert!(fin["sub_status"] == "done" && !str_of(&fin["done_at"]).is_empty());
    assert_eq!(
        pluck(&fin["sub_history"], "action"),
        [
            "submit",
            "acknowledge",
            "return",
            "submit",
            "process",
            "done"
        ]
    );
    assert_eq!(
        act(&manager, "reopen", "Lampiran foto kurang").json()["sub_status"],
        "processing"
    );
    // The worksheet in the package cannot be deleted while the package refers to it.
    assert_eq!(
        app.delete(&format!(
            "/api/records/field_activities/{}",
            str_of(&ws["id"])
        ))
        .headers(&worker)
        .send()
        .status,
        409
    );
}

#[test]
fn test_submission_needs_content_and_day_records() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let worker = h(&app, "field1@example.com", "general");
    let p = project(&app, &admin_headers, json!({"status": "ongoing"}));
    let empty = post(
        &app,
        "field_submissions",
        json!({"date": "2026-10-26", "project_id": p["id"]}),
        &worker,
    );
    assert_eq!(
        empty["warnings"][0]["text"],
        "No daily report in this package"
    );
    let eid = str_of(&empty["id"]);
    let res = app
        .post(&format!("/api/erp/work/submissions/{eid}/act"))
        .json(json!({"action": "submit"}))
        .headers(&worker)
        .send();
    assert_eq!(res.status, 409);
    // A draft can still be deleted by its sender.
    assert_eq!(
        app.delete(&format!("/api/records/field_submissions/{eid}"))
            .headers(&worker)
            .send()
            .status,
        200
    );
    post(
        &app,
        "field_activities",
        json!({"code": "DR-1", "type": "general", "method": "daily_report", "project_id": p["id"], "date": "2026-10-26"}),
        &worker,
    );
    post(
        &app,
        "field_activities",
        json!({"code": "DR-0", "type": "general", "method": "daily_report", "project_id": p["id"], "date": "2026-10-26"}),
        &admin_headers,
    );
    let day = app
        .get(&format!(
            "/api/erp/work/day-records?date=2026-10-26&project_id={}",
            str_of(&p["id"])
        ))
        .headers(&worker)
        .send()
        .json();
    assert_eq!(pluck(&day["daily_reports"], "code"), ["DR-1"]); // field users pick from their own records
    assert_eq!(
        app.get("/api/erp/work/day-records?date=26-10-2026")
            .headers(&worker)
            .send()
            .status,
        422
    );
}

// --------------------------------------------------------------------------- crew roster

#[test]
fn test_roster_daily_rate_visibility() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let worker = h(&app, "field1@example.com", "general");
    let finance = h(&app, "fin@example.com", "finance");
    let lab = h(&app, "lab1@example.com", "lab");
    let p = project(&app, &admin_headers, json!({"status": "ongoing"}));
    let row = json!({"project_id": p["id"], "person_name": "Pekerja Bor A", "position": "driller", "employer_type": "daily",
                     "deploy_start": "2026-10-01", "deploy_end": "2026-10-10", "daily_rate": 250000, "medical_expiry": "2027-06-01",
                     "induction_date": "2026-09-30", "emergency_phone": "0812"});
    let r = post(&app, "crew_deployments", row.clone(), &admin_headers);
    assert!(
        num(&r["man_days"]) == 10.0
            && num(&r["cost_to_date"]) == 2_500_000.0
            && r["deployment_status"] == "finished"
    );
    assert_eq!(
        app.post("/api/records/crew_deployments")
            .json(row.clone())
            .headers(&worker)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.post("/api/records/crew_deployments")
            .json(merged(&row, json!({"deploy_end": "2026-09-01"})))
            .headers(&admin_headers)
            .send()
            .status,
        422
    );
    let seen = app
        .get("/api/records/crew_deployments")
        .headers(&worker)
        .send()
        .json()[0]
        .clone();
    assert!(
        seen.get("daily_rate").is_none()
            && seen.get("cost_to_date").is_none()
            && num(&seen["man_days"]) == 10.0
    );
    let live = app
        .get(&format!(
            "/api/erp/work/roster?project_id={}",
            str_of(&p["id"])
        ))
        .headers(&worker)
        .send()
        .json();
    assert!(
        live["rows"][0].get("daily_rate").is_none()
            && live["rows"][0].get("cost_to_date").is_none()
            && live["projects"][0].get("cost_to_date").is_none()
    );
    assert!(num(&live["projects"][0]["man_days"]) == 10.0 && num(&live["totals"]["people"]) == 1.0);
    let fin = app
        .get("/api/erp/work/roster")
        .headers(&finance)
        .send()
        .json();
    assert!(
        num(&fin["rows"][0]["daily_rate"]) == 250000.0
            && num(&fin["projects"][0]["cost_to_date"]) == 2_500_000.0
    );
    assert_eq!(
        app.get("/api/erp/work/roster").headers(&lab).send().status,
        403
    );
}

// --------------------------------------------------------------------------- laboratory work orders

#[test]
fn test_lab_work_order_from_instruction_follows_tests() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let tech = h(&app, "tech@example.com", "lab");
    let head = h(&app, "head@example.com", "lab");
    let worker = h(&app, "field1@example.com", "general");
    let finance = h(&app, "fin@example.com", "finance");
    let p = project(&app, &admin_headers, json!({"status": "ongoing"}));
    let base = json!({"borehole_id": "BH-01", "sample_ref": "UDS-1", "depth_top": 2.0, "status": "requested",
                      "received": "2026-10-05", "project_id": p["id"]});
    let t1 = post(
        &app,
        "lab_tests",
        merged(&base, json!({"test_type": "moisture"})),
        &tech,
    );
    let t2 = post(
        &app,
        "lab_tests",
        merged(&base, json!({"test_type": "consolidation"})),
        &tech,
    );
    let board = app
        .get("/api/erp/work/lab/board")
        .headers(&tech)
        .send()
        .json();
    let unassigned: BTreeSet<String> = pluck(&board["unassigned"], "id").into_iter().collect();
    assert_eq!(
        unassigned,
        BTreeSet::from([str_of(&t1["id"]), str_of(&t2["id"])])
    );
    let res = app
        .post("/api/erp/work/lab/orders/from-tests")
        .json(json!({"test_ids": [t1["id"], t2["id"]], "technician": "tech@example.com"}))
        .headers(&tech)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    let o = res.json();
    // Consolidation governs: 21 working days after Mon 5 Oct: 6–9 (4), 12–16 (9), 19–23 (14), 26–30 Oct (19), 2–3 Nov -> Tue 3 Nov.
    assert!(
        str_of(&o["number"]).starts_with("LWO-")
            && o["source"] == "instruction"
            && o["due_date"] == "2026-11-03"
    );
    assert!(
        o["status"] == "received"
            && num(&o["progress_pct"]) == 0.0
            && o["client_id"] == p["client_id"]
    );
    let order_url = format!("/api/records/lab_work_orders/{}", str_of(&o["id"]));
    // Testing one test moves the order on; the stored record follows the test.
    put(&app, "lab_tests", &t1, json!({"status": "testing"}), &tech);
    let o = app.get(&order_url).headers(&tech).send().json();
    assert!(o["status"] == "in_testing" && num(&o["progress_pct"]) == 25.0); // (0.5 testing + 0 requested) / 2
    let t1_now = app
        .get(&format!("/api/records/lab_tests/{}", str_of(&t1["id"])))
        .headers(&tech)
        .send()
        .json();
    let t1 = put(
        &app,
        "lab_tests",
        &t1_now,
        json!({"status": "done", "tested": "2026-10-07"}),
        &tech,
    );
    let t2 = put(
        &app,
        "lab_tests",
        &t2,
        json!({"status": "done", "tested": "2026-10-20"}),
        &tech,
    );
    let o = app.get(&order_url).headers(&tech).send().json();
    assert!(o["status"] == "awaiting_review" && num(&o["progress_pct"]) == 80.0);
    let board = app
        .get("/api/erp/work/lab/board")
        .headers(&tech)
        .send()
        .json();
    assert!(num(&board["kpis"]["awaiting_review"]) == 1.0 && board["unassigned"] == json!([]));
    let categories: BTreeSet<String> = pluck(&board["queue"], "category").into_iter().collect();
    assert_eq!(
        categories,
        BTreeSet::from(["index".to_string(), "consolidation".to_string()])
    );
    assert!(items(&board["queue"]).iter().all(|q| items(&q["items"])
        .iter()
        .all(|i| i["stage"] == "review" && i["order"]["number"] == o["number"])));
    // Reporting before authorisation is flagged (refused when Operations settings require authorisation).
    let early = put(
        &app,
        "lab_work_orders",
        &o,
        json!({"reported_on": "2026-10-21"}),
        &tech,
    );
    assert!(
        early["status"] == "reported"
            && str_of(&early["warnings"][0]["text"]).starts_with("Reported before every test")
    );
    put(
        &app,
        "lab_work_orders",
        &early,
        json!({"reported_on": ""}),
        &tech,
    );
    for t in [&t1, &t2] {
        put(&app, "lab_tests", t, json!({"authorised": true}), &head);
    }
    let o = app.get(&order_url).headers(&tech).send().json();
    assert!(
        o["status"] == "ready"
            && num(&o["progress_pct"]) == 100.0
            && num(&o["tests_authorised"]) == 2.0
    );
    // Reported Wed 28 Oct: 17 working days, on or before the due date of 3 Nov.
    let o = put(
        &app,
        "lab_work_orders",
        &o,
        json!({"reported_on": "2026-10-28", "report_ref": "LAB-001"}),
        &tech,
    );
    assert!(
        o["status"] == "reported"
            && num(&o["turnaround_days"]) == 17.0
            && o["on_time"] == "yes"
            && num(&o["warning_count"]) == 0.0
    );
    // A second order with the same test is flagged; mixing projects is refused.
    let dup = post(
        &app,
        "lab_work_orders",
        json!({"received": "2026-10-06", "tests": [{"lab_test_id": t1["id"]}]}),
        &tech,
    );
    assert!(pluck(&dup["warnings"], "text")
        .iter()
        .any(|w| w.starts_with("{sample} {test} is also on work order")));
    let p2 = post(
        &app,
        "projects",
        json!({"code": "WRK-2", "name": "Proyek Dua", "client_id": p["client_id"]}),
        &admin_headers,
    );
    let t3 = post(
        &app,
        "lab_tests",
        merged(
            &base,
            json!({"test_type": "atterberg", "project_id": p2["id"]}),
        ),
        &tech,
    );
    assert_eq!(
        app.post("/api/erp/work/lab/orders/from-tests")
            .json(json!({"test_ids": [t2["id"], t3["id"]]}))
            .headers(&tech)
            .send()
            .status,
        422
    );
    // Field staff cannot open the board or create orders; finance reads the board but cannot create.
    assert_eq!(
        app.get("/api/erp/work/lab/board")
            .headers(&worker)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.post("/api/erp/work/lab/orders/from-tests")
            .json(json!({"test_ids": [t3["id"]]}))
            .headers(&worker)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.get("/api/erp/work/lab/board")
            .headers(&finance)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.post("/api/erp/work/lab/orders/from-tests")
            .json(json!({"test_ids": [t3["id"]]}))
            .headers(&finance)
            .send()
            .status,
        403
    );
}

#[test]
fn test_overview_for_management() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let p = project(&app, &admin_headers, json!({"status": "ongoing"}));
    let res = app
        .get("/api/erp/work/overview")
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200);
    let data = res.json();
    assert!(num(&data["tasks"]["open"]) == 7.0 && data["tasks"]["projects"][0]["code"] == "WRK-1");
    assert!(
        num(&data["lab"]["open"]) == 0.0
            && num(&data["crew"]["people"]) == 0.0
            && num(&data["submissions"]["waiting"]) == 0.0
    );
    let worker = h(&app, "field1@example.com", "general");
    assert_eq!(
        app.get("/api/erp/work/overview")
            .headers(&worker)
            .send()
            .status,
        403
    );
    assert_eq!(p["status"], "ongoing");
}
