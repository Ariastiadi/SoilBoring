//! Port of `backend/tests/test_reports.py`: the borehole log API (create, list, edit, delete)
//! and the reports.csv store behind it.

use serde_json::{json, Map, Value};
use soilboring_server::{auth, docstore, storage};

use crate::common::*;

fn record(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("a JSON object")
}

#[test]
fn test_all_data_endpoints_require_auth() {
    let app = TestApp::new();
    for (method, url) in [
        ("get", "/api/reports"),
        ("get", "/api/dashboard"),
        ("get", "/api/summaries?period=weekly"),
        ("post", "/api/ai/analyze"),
    ] {
        let res = match method {
            "get" => app.get(url).send(),
            _ => app.post(url).send(),
        };
        assert_eq!(res.status, 401, "{url}");
    }
}

#[test]
fn test_create_list_and_submitted_by() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/reports")
        .json(sample_report(json!({"SubmittedBy": "spoofed@evil.com"})))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201);
    let rows = app
        .get("/api/reports")
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["SubmittedBy"], "admin@example.com");
    assert_eq!(rows[0]["GroundwaterEncountered"], "True");
}

#[test]
fn test_duplicate_borehole_id_is_rejected_case_insensitively() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    assert_eq!(
        app.post("/api/reports")
            .json(sample_report(json!({})))
            .headers(&admin_headers)
            .send()
            .status,
        201
    );
    let dup = app
        .post("/api/reports")
        .json(sample_report(json!({"BoreholeID": "bh-001"})))
        .headers(&admin_headers)
        .send();
    assert_eq!(dup.status, 409);
}

#[test]
fn test_invalid_payloads_are_rejected() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let cases = [
        json!({"Latitude": "95"}),
        json!({"Longitude": "abc"}),
        json!({"FinalDepth_m": "-3"}),
        json!({"StartDate": "10/03/2026"}),
        json!({"StartDate": "2026-04-01", "EndDate": "2026-03-01"}),
        json!({"BoreholeID": "   "}),
        json!({"GroundwaterEncountered": "maybe"}),
    ];
    for over in cases {
        let res = app
            .post("/api/reports")
            .json(sample_report(over.clone()))
            .headers(&admin_headers)
            .send();
        assert_eq!(res.status, 422, "{over}");
    }
    assert_eq!(
        app.get("/api/reports")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );
}

#[test]
fn test_edit_whitelists_fields() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(json!({})))
        .headers(&admin_headers)
        .send();
    let res = app
        .put("/api/reports/BH-001")
        .headers(&admin_headers)
        .json(json!({"Remarks": "updated", "BoreholeID": "HACK", "SubmittedBy": "x@y.z", "Unknown": "1"}))
        .send();
    assert_eq!(res.status, 200);
    let row = app
        .get("/api/reports")
        .headers(&admin_headers)
        .send()
        .json()[0]
        .clone();
    assert_eq!(row["Remarks"], "updated");
    assert_eq!(row["BoreholeID"], "BH-001");
    assert_eq!(row["SubmittedBy"], "admin@example.com");
}

#[test]
fn test_edit_rejects_date_inversion_against_stored_value() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(json!({})))
        .headers(&admin_headers)
        .send();
    let res = app
        .put("/api/reports/BH-001")
        .headers(&admin_headers)
        .json(json!({"EndDate": "2026-03-01"}))
        .send();
    assert_eq!(res.status, 422);
}

#[test]
fn test_general_user_can_only_touch_own_logs() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let general_headers = app.general_headers();
    app.post("/api/reports")
        .json(sample_report(json!({"BoreholeID": "ADMIN-1"})))
        .headers(&admin_headers)
        .send();
    app.post("/api/reports")
        .json(sample_report(json!({"BoreholeID": "MINE-1"})))
        .headers(&general_headers)
        .send();

    let put = |id: &str, h: &Headers| {
        app.put(&format!("/api/reports/{id}"))
            .json(json!({"Remarks": "x"}))
            .headers(h)
            .send()
            .status
    };
    let delete = |id: &str, h: &Headers| {
        app.delete(&format!("/api/reports/{id}"))
            .headers(h)
            .send()
            .status
    };
    assert_eq!(put("ADMIN-1", &general_headers), 403);
    assert_eq!(delete("ADMIN-1", &general_headers), 403);
    assert_eq!(
        app.put("/api/reports/MINE-1")
            .json(json!({"Remarks": "ok"}))
            .headers(&general_headers)
            .send()
            .status,
        200
    );
    assert_eq!(delete("MINE-1", &general_headers), 200);
    assert_eq!(delete("ADMIN-1", &admin_headers), 200);
}

#[test]
fn test_missing_report_returns_404() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    assert_eq!(
        app.delete("/api/reports/NOPE")
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
    assert_eq!(
        app.put("/api/reports/NOPE")
            .json(json!({"Remarks": "x"}))
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
}

#[test]
fn test_concurrent_saves_do_not_lose_rows() {
    let _app = TestApp::new();
    std::thread::scope(|scope| {
        for i in 0..25 {
            scope.spawn(move || {
                let report = record(sample_report(json!({"BoreholeID": format!("BH-{i:03}")})));
                storage::save_report(&report, Some("t@example.com")).expect("save_report");
            });
        }
    });
    assert_eq!(storage::load_reports().unwrap().len(), 25);
}

#[test]
fn test_unknown_csv_columns_return_conflict_instead_of_crashing() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    docstore::write_text(storage::DOC, "Foo,Bar\n1,2\n", false).unwrap();
    assert_eq!(
        app.get("/api/reports")
            .headers(&admin_headers)
            .send()
            .status,
        409
    );
}

#[test]
fn test_older_csv_with_fewer_columns_is_migrated_on_write() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    docstore::write_text(
        storage::DOC,
        "BoreholeID,ProjectName\nBH-OLD,Legacy\n",
        false,
    )
    .unwrap();
    assert_eq!(
        app.post("/api/reports")
            .json(sample_report(json!({})))
            .headers(&admin_headers)
            .send()
            .status,
        201
    );
    let rows = app
        .get("/api/reports")
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(pluck(&rows, "BoreholeID"), ["BH-OLD", "BH-001"]);
}

/// File mode only (skipped in Postgres mode, like the pytest `skipif`).
#[test]
fn test_file_permissions_data_readable_secrets_private() {
    use std::os::unix::fs::PermissionsExt;

    let app = TestApp::new();
    if docstore::use_database() {
        return;
    }
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(json!({})))
        .headers(&admin_headers)
        .send();
    let mode = |name: &str| {
        std::fs::metadata(data_dir().join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert!(
        mode(storage::DOC) & 0o044 != 0,
        "reports.csv should stay readable for host backups"
    );
    assert_eq!(mode(auth::USERS_DOC), 0o600);
}
