//! Port of `backend/tests/test_regressions.py`: regression tests for bugs found in the second
//! review.
//!
//! `test_throttle_table_is_bounded` patches `auth._MAX_TRACKED_KEYS`; it is the unit test
//! `auth::tests::throttle_table_is_bounded`. Parametrized tests run their cases in a loop,
//! each case with a fresh app.

use serde_json::{json, Map, Value};
use soilboring_server::error::AppError;
use soilboring_server::{analytics, auth, docstore, storage};

use crate::common::*;

fn record(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("a JSON object")
}

/// `dict(sample_report(**overrides), SubmittedBy=email)`
fn owned(overrides: Value, email: &str) -> Map<String, Value> {
    record(merged(
        &sample_report(overrides),
        json!({"SubmittedBy": email}),
    ))
}

/// Python's `str(value)` of a sample report value.
fn py_str(v: &Value) -> String {
    match v {
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => str_of(other),
    }
}

#[test]
fn test_unknown_or_missing_role_is_not_admin() {
    let app = TestApp::new();
    let users = json!([
        {"email": "v@example.com", "password": "viewerpass1", "role": "Viewer"},
        {"email": "n@example.com", "password": "nopass-role1"},
        {"email": "g@example.com", "password": "generalpass1", "role": "General"},
    ]);
    docstore::write_text(auth::USERS_DOC, &users.to_string(), false).unwrap();
    for (email, pw) in [
        ("v@example.com", "viewerpass1"),
        ("n@example.com", "nopass-role1"),
    ] {
        let h = app.login_headers(email, pw);
        assert_eq!(
            app.get("/api/auth/me").headers(&h).send().json()["role"],
            "general"
        );
        assert_eq!(app.get("/api/users").headers(&h).send().status, 403);
    }
    // Upper-case spelling of a valid role is accepted as that role.
    let h = app.login_headers("g@example.com", "generalpass1");
    assert_eq!(
        app.get("/api/auth/me").headers(&h).send().json()["role"],
        "general"
    );
}

#[test]
fn test_parallel_wrong_passwords_cannot_bypass_lockout() {
    let app = TestApp::new();
    app.make_general("victim@example.com");
    let codes: Vec<u16> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..20)
            .map(|i| {
                let app = &app;
                scope.spawn(move || {
                    app.post("/api/auth/login")
                        .json(json!({"email": "victim@example.com", "password": format!("wrong-{i}xx")}))
                        .send()
                        .status
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let count = |code: u16| codes.iter().filter(|c| **c == code).count();
    assert!(count(401) <= auth::MAX_FAILED_LOGINS, "{codes:?}");
    assert!(count(429) >= 20 - auth::MAX_FAILED_LOGINS, "{codes:?}");
}

#[test]
fn test_parallel_correct_logins_are_not_locked_out() {
    let app = TestApp::new();
    let (email, password) = app.make_general("crew@example.com");
    let codes: Vec<u16> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (app, email, password) = (&app, &email, &password);
                scope.spawn(move || {
                    app.post("/api/auth/login")
                        .json(json!({"email": email, "password": password}))
                        .send()
                        .status
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(codes, [200; 8]);
}

#[test]
fn test_legacy_dict_users_file_strips_emails() {
    let app = TestApp::new();
    docstore::write_text(
        auth::USERS_DOC,
        &json!({" Boss@Example.com ": "legacy-password"}).to_string(),
        false,
    )
    .unwrap();
    app.login_headers("boss@example.com", "legacy-password");
}

#[test]
fn test_extra_csv_column_is_409_everywhere() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    docstore::write_text(
        storage::DOC,
        &format!("{},Extra\n", storage::HEADERS.join(",")),
        false,
    )
    .unwrap();
    let calls = [
        ("get", "/api/reports", None),
        ("get", "/api/dashboard", None),
        ("get", "/api/summaries?period=weekly", None),
        ("post", "/api/ai/analyze", Some(json!({"question": "hi"}))),
        ("delete", "/api/reports/BH-1", None),
        ("put", "/api/reports/BH-1", Some(json!({}))),
        ("post", "/api/reports", Some(sample_report(json!({})))),
    ];
    for (method, path, body) in calls {
        let mut req = match method {
            "get" => app.get(path),
            "post" => app.post(path),
            "put" => app.put(path),
            _ => app.delete(path),
        }
        .headers(&admin_headers);
        if let Some(body) = body {
            req = req.json(body);
        }
        let res = req.send();
        assert_eq!(res.status, 409, "{method} {path}");
    }
}

#[test]
fn test_csv_with_bom_is_read() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let sample = sample_report(json!({}));
    let row: Vec<String> = storage::HEADERS
        .iter()
        .map(|h| sample.get(*h).map(py_str).unwrap_or_default())
        .collect();
    docstore::write_text(
        storage::DOC,
        &format!(
            "\u{feff}{}\n{}\n",
            storage::HEADERS.join(","),
            row.join(",")
        ),
        false,
    )
    .unwrap();
    let res = app.get("/api/reports").headers(&admin_headers).send();
    assert_eq!(res.status, 200);
    assert_eq!(res.json()[0]["BoreholeID"], "BH-001");
}

#[test]
fn test_put_null_cannot_blank_required_fields() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(json!({})))
        .headers(&admin_headers)
        .send();
    let res = app
        .put("/api/reports/BH-001")
        .json(json!({"StartDate": null, "ProjectName": null, "FinalDepth_m": null}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 422);
    assert_eq!(
        storage::get_report("BH-001").unwrap().unwrap()["ProjectName"],
        "Proyek Jalan Layang"
    );
    // Optional fields can still be cleared.
    let res = app
        .put("/api/reports/BH-001")
        .json(json!({"Remarks": null}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200);
}

#[test]
fn test_put_end_before_stored_start_is_rejected() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(json!({})))
        .headers(&admin_headers)
        .send();
    let start = storage::get_report("BH-001").unwrap().unwrap()["StartDate"].clone();
    let res = app
        .put("/api/reports/BH-001")
        .json(json!({"EndDate": "2000-01-01"}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 422);
    assert_eq!(
        storage::get_report("BH-001").unwrap().unwrap()["StartDate"],
        start
    );
}

#[test]
fn test_non_ascii_bearer_token_is_401() {
    let app = TestApp::new();
    let res = app
        .get("/api/reports")
        .header_bytes("Authorization", b"Bearer abc.\xe9")
        .send();
    assert_eq!(res.status, 401);
}

#[test]
fn test_short_admin_password_does_not_crash_startup() {
    let app = TestApp::new();
    app.setenv("ADMIN_EMAIL", "a@example.com");
    app.setenv("ADMIN_PASSWORD", "short");
    // What the server runs at startup (`app::startup`); it must not fail.
    assert_eq!(auth::bootstrap_admin_from_env().unwrap(), None);
    assert_eq!(app.get("/api/health").send().status, 200);
    assert_eq!(auth::list_users().unwrap(), Vec::<Value>::new());
}

#[test]
fn test_intranet_emails_can_log_in() {
    for email in ["admin@company.local", "ops@intranet"] {
        let app = TestApp::new();
        auth::create_user(email, "longpassword1", "admin").unwrap();
        let res = app
            .post("/api/auth/login")
            .json(json!({"email": email, "password": "longpassword1"}))
            .send();
        assert_eq!(res.status, 200, "{email}");
    }
}

#[test]
fn test_invalid_email_is_rejected_by_cli_path() {
    let _app = TestApp::new();
    match auth::create_user("not-an-email", "longpassword1", "admin") {
        Err(AppError::Http { .. }) => {}
        other => panic!("expected an HTTP error, got {other:?}"),
    }
}

#[test]
fn test_unsafe_new_ids_are_rejected() {
    for bad_id in ["BH/01", "BH%01", "BH?1", ".", ".."] {
        let app = TestApp::new();
        let admin_headers = app.admin_headers();
        let res = app
            .post("/api/reports")
            .json(sample_report(json!({"BoreholeID": bad_id})))
            .headers(&admin_headers)
            .send();
        assert_eq!(res.status, 422, "{bad_id}");
    }
}

#[test]
fn test_legacy_id_with_slash_can_be_deleted() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    storage::write_reports(&[owned(json!({"BoreholeID": "BH/01"}), "admin@example.com")]).unwrap();
    assert_eq!(
        app.delete("/api/reports/BH%2F01")
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    assert!(storage::load_reports().unwrap().is_empty());
}

#[test]
fn test_delete_only_removes_the_checked_row() {
    let app = TestApp::new();
    let _admin_headers = app.admin_headers();
    app.make_general("g@example.com");
    let gh = app.login_headers("g@example.com", "correct-horse-1");
    storage::write_reports(&[
        owned(json!({"BoreholeID": "bh-9"}), "g@example.com"),
        owned(json!({"BoreholeID": "BH-9"}), "admin@example.com"),
    ])
    .unwrap();
    assert_eq!(
        app.delete("/api/reports/bh-9").headers(&gh).send().status,
        200
    );
    let remaining = storage::load_reports().unwrap();
    let ids: Vec<String> = remaining.iter().map(|r| str_of(&r["BoreholeID"])).collect();
    assert_eq!(ids, ["BH-9"]);
    // The admin-owned row cannot be reached by the general user.
    assert_eq!(
        app.delete("/api/reports/BH-9").headers(&gh).send().status,
        403
    );
}

#[test]
fn test_ambiguous_case_only_match_is_409() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    storage::write_reports(&[
        owned(json!({"BoreholeID": "bh-9"}), "admin@example.com"),
        owned(json!({"BoreholeID": "BH-9"}), "admin@example.com"),
    ])
    .unwrap();
    assert_eq!(
        app.delete("/api/reports/Bh-9")
            .headers(&admin_headers)
            .send()
            .status,
        409
    );
    assert_eq!(storage::load_reports().unwrap().len(), 2);
}

#[test]
fn test_old_token_rejected_after_account_recreated() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.make_general("w@example.com");
    let h = app.login_headers("w@example.com", "correct-horse-1");
    app.delete("/api/users/w@example.com")
        .headers(&admin_headers)
        .send();
    auth::create_user("w@example.com", "other-password-9", "general").unwrap();
    assert_eq!(app.get("/api/auth/me").headers(&h).send().status, 401);
}

/// The pytest moves the clock a minute between the two summaries. The Rust clock cannot be
/// patched; the "as_of" time is left out of the cached narrative's key (as in Python), so two
/// summaries in a row, whatever their "as_of", ask the AI service once.
#[test]
fn test_summary_cache_survives_clock_minute() {
    let app = TestApp::new();
    let ai = FakeAiServer::start(json!({"message": {"role": "assistant", "content": "narrative"}}));
    app.setenv("OLLAMA_URL", &ai.url);
    let rows = vec![record(sample_report(json!({})))];
    let options = analytics::SummaryOptions {
        month: Some(3),
        year: Some(2026),
        lang: "en".into(),
        ..analytics::SummaryOptions::default()
    };
    let first = analytics::build_summary_report(&rows, "monthly", &options);
    let second = analytics::build_summary_report(&rows, "monthly", &options);
    assert_eq!(first["narrative"], "narrative");
    assert_eq!(second["narrative"], "narrative");
    assert_eq!(ai.received().len(), 1);
}

#[test]
fn test_summary_blank_depth_and_requested_label() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    storage::write_reports(&[record(sample_report(json!({"FinalDepth_m": ""})))]).unwrap();
    let start_date = str_of(&sample_report(json!({}))["StartDate"]);
    let start = format!("{}01", &start_date[..8]);
    let end = format!("{}28", &start_date[..8]);
    let res = app
        .get(&format!(
            "/api/summaries?period=weekly&start_date={start}&end_date={end}"
        ))
        .headers(&admin_headers)
        .send()
        .json();
    assert!(!str_of(&res["text"]).contains("None"));
    assert_eq!(res["period_label"], format!("{start} to {end}"));
}

/// The pytest patches `requests.post` to return `{"message": "oops"}`; here a local stand-in
/// AI server answers that.
#[test]
fn test_malformed_ollama_reply_is_not_500() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let ai = FakeAiServer::start(json!({"message": "oops"}));
    app.setenv("OLLAMA_URL", &ai.url);
    let res = app
        .post("/api/ai/analyze")
        .json(json!({"question": "q"}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200);
    assert!(str_of(&res.json()["answer"]).contains("unexpected"));
}

/// Needs root (skipped otherwise, like the pytest `skipif`).
#[test]
fn test_root_written_file_keeps_data_folder_owner() {
    use std::os::unix::fs::MetadataExt;

    let tmp = TempDir::new();
    let probe = tmp.path().join(".probe");
    std::fs::write(&probe, "").unwrap();
    if std::fs::metadata(&probe).unwrap().uid() != 0 {
        return;
    }
    std::fs::remove_file(&probe).unwrap();
    std::os::unix::fs::chown(tmp.path(), Some(65534), Some(65534)).unwrap();
    let target = tmp.path().join("users.json");
    docstore::atomic_write_file(&target, "[]", true).unwrap();
    let meta = std::fs::metadata(&target).unwrap();
    assert_eq!((meta.uid(), meta.gid()), (65534, 65534));
}

#[test]
fn test_control_characters_are_stripped_and_lists_rejected() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(json!({})))
        .headers(&admin_headers)
        .send();
    let res = app
        .put("/api/reports/BH-001")
        .json(json!({"Remarks": "a\u{0}b\u{1b}c\r\nd"}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200);
    assert_eq!(
        storage::get_report("BH-001").unwrap().unwrap()["Remarks"],
        "abc\nd"
    );
    assert!(!docstore::read_text(storage::DOC)
        .unwrap()
        .unwrap()
        .contains('\u{0}'));
    let res = app
        .put("/api/reports/BH-001")
        .json(json!({"Remarks": ["x"]}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 422);
}

#[test]
fn test_negative_spt_is_rejected() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/reports")
        .json(sample_report(json!({"Avg_SPT_N60": "-3"})))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 422);
}
