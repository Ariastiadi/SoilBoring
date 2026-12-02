//! Port of `backend/tests/test_signup.py`: account requests from the sign-in page; nobody gets
//! in before an admin approves.

use serde_json::{json, Value};
use soilboring_server::signup;

use crate::common::*;

fn request() -> Value {
    json!({"email": "new.staff@example.com", "password": "field-book-77", "name": "Budi  Santoso",
           "department": "lab", "note": "Lab staff, project A"})
}

const EMAIL: &str = "new.staff@example.com";
const PASSWORD: &str = "field-book-77";

fn post_signup(app: &TestApp, body: Value) -> TestResponse {
    app.post("/api/auth/signup").json(body).send()
}

#[test]
fn test_request_waits_for_approval_then_signs_in_with_own_password() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    assert_eq!(app.get("/api/config").send().json()["signup"], true);
    let res = post_signup(&app, request());
    assert!(res.status == 202 && res.json() == json!({"status": "pending"}));

    // Not an account yet
    assert_eq!(
        app.post("/api/auth/login")
            .json(json!({"email": EMAIL, "password": PASSWORD}))
            .send()
            .status,
        401
    );

    let pending = app
        .get("/api/users/requests")
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(pending.as_array().unwrap().len(), 1);
    let item = &pending[0];
    assert!(item["email"] == EMAIL && item["name"] == "Budi Santoso");
    assert!(
        item["department"] == "lab"
            && item["suggested_role"] == "lab"
            && item["note"] == "Lab staff, project A"
    );
    assert!(item.get("password").is_none());

    let res = app
        .post(&format!("/api/users/requests/{EMAIL}/approve"))
        .json(json!({"role": "lab"}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    assert_eq!(
        app.get("/api/users/requests")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );

    let headers = app.login_headers(EMAIL, PASSWORD);
    let me = app.get("/api/auth/me").headers(&headers).send().json();
    assert_eq!(me["role"], "lab");
    let users = app.get("/api/users").headers(&admin_headers).send().json();
    let user = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["email"] == EMAIL)
        .unwrap();
    assert_eq!(user["name"], "Budi Santoso");
}

#[test]
fn test_reject_removes_the_request() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    post_signup(&app, request());
    assert_eq!(
        app.delete(&format!("/api/users/requests/{EMAIL}"))
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.get("/api/users/requests")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );
    assert_eq!(
        app.post(&format!("/api/users/requests/{EMAIL}/approve"))
            .json(json!({"role": "general"}))
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
}

#[test]
fn test_only_admins_see_and_handle_requests() {
    let app = TestApp::new();
    let general_headers = app.general_headers();
    post_signup(&app, request());
    assert_eq!(
        app.get("/api/users/requests")
            .headers(&general_headers)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.post(&format!("/api/users/requests/{EMAIL}/approve"))
            .json(json!({"role": "admin"}))
            .headers(&general_headers)
            .send()
            .status,
        403
    );
    assert_eq!(app.get("/api/users/requests").send().status, 401);
}

#[test]
fn test_existing_account_gets_the_same_answer_and_is_not_changed() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let (email, password) = app.make_general("worker@example.com");
    let res = post_signup(
        &app,
        merged(
            &request(),
            json!({"email": email, "password": "another-pass-9"}),
        ),
    );
    assert!(res.status == 202 && res.json() == json!({"status": "pending"}));
    assert_eq!(
        app.get("/api/users/requests")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );
    app.login_headers(&email, &password); // old password still works
}

#[test]
fn test_a_second_request_cannot_overwrite_the_first() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    post_signup(&app, request());
    post_signup(
        &app,
        merged(
            &request(),
            json!({"password": "someone-else-1", "name": "Someone Else"}),
        ),
    );
    let pending = app
        .get("/api/users/requests")
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(pluck(&pending, "name"), ["Budi Santoso"]);
    app.post(&format!("/api/users/requests/{EMAIL}/approve"))
        .json(json!({"role": "general"}))
        .headers(&admin_headers)
        .send();
    app.login_headers(EMAIL, PASSWORD);
}

#[test]
fn test_validation_and_rate_limit() {
    let app = TestApp::new();
    assert_eq!(
        post_signup(&app, merged(&request(), json!({"password": "short"}))).status,
        400
    );
    assert_eq!(
        post_signup(&app, merged(&request(), json!({"name": " x "}))).status,
        400
    );
    assert_eq!(
        post_signup(&app, merged(&request(), json!({"email": "not-an-email"}))).status,
        422
    );
    let codes: Vec<u16> = (0..signup::SIGNUPS_PER_HOUR + 1)
        .map(|i| {
            post_signup(
                &app,
                merged(&request(), json!({"email": format!("p{i}@example.com")})),
            )
            .status
        })
        .collect();
    assert_eq!(*codes.last().unwrap(), 429);
}

#[test]
fn test_switched_off_in_company_settings() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/records/settings")
        .json(json!({"company_name": "PT Contoh", "self_signup": false}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    assert_eq!(app.get("/api/config").send().json()["signup"], false);
    assert_eq!(post_signup(&app, request()).status, 403);
}

#[test]
fn test_switched_off_by_environment() {
    let app = TestApp::new();
    app.setenv("SELF_SIGNUP", "false");
    assert_eq!(app.get("/api/config").send().json()["signup"], false);
    assert_eq!(post_signup(&app, request()).status, 403);
}

#[test]
fn test_temporary_inboxes_are_refused() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    for email in [
        "someone@mailinator.com",
        "x@sub.10minutemail.com",
        "y@MAILINATOR.COM",
    ] {
        let res = post_signup(&app, merged(&request(), json!({"email": email})));
        assert_eq!(res.status, 400, "{email}");
        assert!(res.detail().contains("temporary inbox"));
    }
    assert_eq!(
        app.get("/api/users/requests")
            .headers(&admin_headers)
            .send()
            .json(),
        json!([])
    );
    assert!(signup::is_disposable("a@mailinator.com") && !signup::is_disposable("a@gmail.com"));
    assert!(!signup::is_disposable("budi@contoh.co.id"));
}
