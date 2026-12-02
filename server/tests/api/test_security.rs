//! Port of `backend/tests/test_security.py`: two-step verification, recovery codes, reset links
//! and lockouts.

use serde_json::{json, Value};
use soilboring_server::{audit, auth};

use crate::common::*;

/// `_code(secret, offset)`: the authenticator code of now (+ offset steps).
fn code(secret: &str, offset: i64) -> String {
    let step = chrono::Utc::now().timestamp() / auth::TOTP_STEP;
    auth::totp_at(secret, step + offset).expect("valid TOTP secret")
}

fn login(app: &TestApp, body: Value) -> TestResponse {
    app.post("/api/auth/login").json(body).send()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(str_of).collect()
}

#[test]
fn test_two_step_verification_flow() {
    let app = TestApp::new();
    let (email, password) = app.make_user("mfa@example.com", DEFAULT_PASSWORD, "general");
    let headers = app.login_headers(&email, &password);
    let setup = app
        .post("/api/auth/2fa/setup")
        .headers(&headers)
        .send()
        .json();
    let secret = str_of(&setup["secret"]);
    assert!(str_of(&setup["otpauth_uri"]).starts_with("otpauth://totp/"));
    assert_eq!(
        app.post("/api/auth/2fa/enable")
            .json(json!({"code": "000000"}))
            .headers(&headers)
            .send()
            .status,
        400
    );
    let res = app
        .post("/api/auth/2fa/enable")
        .json(json!({"code": code(&secret, 0)}))
        .headers(&headers)
        .send();
    assert_eq!(res.status, 200);
    let codes = strings(&res.json()["recovery_codes"]);
    let unique: std::collections::HashSet<&String> = codes.iter().collect();
    assert!(codes.len() == 10 && unique.len() == 10);

    let no_code = login(&app, json!({"email": email, "password": password}));
    assert!(no_code.status == 401 && no_code.detail() == "otp_required");
    let wrong = login(
        &app,
        json!({"email": email, "password": password, "otp": "123456"}),
    );
    assert!(wrong.status == 401 && wrong.detail() == "Invalid authentication code");
    let ok = login(
        &app,
        json!({"email": email, "password": password, "otp": code(&secret, 1)}),
    );
    assert_eq!(ok.status, 200);
    // A code cannot be used twice.
    let again = login(
        &app,
        json!({"email": email, "password": password, "otp": code(&secret, 1)}),
    );
    assert_eq!(again.status, 401);
    // Recovery code works once.
    let rec = login(
        &app,
        json!({"email": email, "password": password, "otp": codes[0].to_lowercase()}),
    );
    assert_eq!(rec.status, 200);
    assert_eq!(
        login(
            &app,
            json!({"email": email, "password": password, "otp": codes[0]})
        )
        .status,
        401
    );
    let me = app
        .get("/api/auth/me")
        .headers(&bearer(rec.json()["token"].as_str().unwrap()))
        .send()
        .json();
    assert!(me["totp_enabled"] == true && me["recovery_codes_left"] == 9);
}

#[test]
fn test_admin_can_turn_off_2fa_and_users_list_shows_it() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let (email, password) = app.make_user("lost@example.com", DEFAULT_PASSWORD, "general");
    let headers = app.login_headers(&email, &password);
    let secret = str_of(
        &app.post("/api/auth/2fa/setup")
            .headers(&headers)
            .send()
            .json()["secret"],
    );
    app.post("/api/auth/2fa/enable")
        .json(json!({"code": code(&secret, 0)}))
        .headers(&headers)
        .send();
    let users = app.get("/api/users").headers(&admin_headers).send().json();
    let user = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["email"] == "lost@example.com")
        .unwrap();
    assert_eq!(user["totp_enabled"], true);
    assert_eq!(
        app.delete("/api/users/lost@example.com/2fa")
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    assert_eq!(
        login(&app, json!({"email": email, "password": password})).status,
        200
    );
}

#[test]
fn test_forgot_password_with_recovery_code() {
    let app = TestApp::new();
    let (email, password) = app.make_user("forget@example.com", DEFAULT_PASSWORD, "general");
    let headers = app.login_headers(&email, &password);
    let codes = strings(
        &app.post("/api/auth/recovery-codes")
            .json(json!({"password": password}))
            .headers(&headers)
            .send()
            .json()["recovery_codes"],
    );
    let reset = |body: Value| app.post("/api/auth/reset-with-code").json(body).send();
    let bad = reset(
        json!({"email": email, "recovery_code": "AAAA-AAAA", "new_password": "brand-new-pass"}),
    );
    assert_eq!(bad.status, 400);
    let res =
        reset(json!({"email": email, "recovery_code": codes[3], "new_password": "brand-new-pass"}));
    assert_eq!(res.status, 200);
    assert_eq!(
        login(&app, json!({"email": email, "password": "brand-new-pass"})).status,
        200
    );
    // Old sessions die with the old password; the code is used up.
    assert_eq!(app.get("/api/auth/me").headers(&headers).send().status, 401);
    let again =
        reset(json!({"email": email, "recovery_code": codes[3], "new_password": "another-pass-1"}));
    assert_eq!(again.status, 400);
}

#[test]
fn test_reset_link_token() {
    let app = TestApp::new();
    let (email, _password) = app.make_user("mail@example.com", DEFAULT_PASSWORD, "general");
    let token = auth::make_reset_token(&email).unwrap().unwrap();
    // A reset token is never accepted as a session.
    assert_eq!(
        app.get("/api/auth/me")
            .headers(&bearer(&token))
            .send()
            .status,
        401
    );
    assert_eq!(
        app.post("/api/auth/reset")
            .json(json!({"token": token, "new_password": "from-email-1"}))
            .send()
            .status,
        200
    );
    assert_eq!(
        login(&app, json!({"email": email, "password": "from-email-1"})).status,
        200
    );
    // Single use: the password changed, so the same link is dead.
    assert_eq!(
        app.post("/api/auth/reset")
            .json(json!({"token": token, "new_password": "from-email-2"}))
            .send()
            .status,
        400
    );
    app.setenv("SMTP_HOST", "smtp.example.com");
    app.setenv("APP_BASE_URL", "https://soil.example.com");
    app.capture_mails();
    assert_eq!(
        app.post("/api/auth/forgot")
            .json(json!({"email": email}))
            .send()
            .json()["email_enabled"],
        true
    );
    assert_eq!(
        app.post("/api/auth/forgot")
            .json(json!({"email": "nobody@example.com"}))
            .send()
            .status,
        200
    );
    let sent = app.mails();
    assert!(sent.len() == 1 && sent[0].body.contains("https://soil.example.com/#reset="));
}

#[test]
fn test_lockout_is_shared_through_storage() {
    let app = TestApp::new();
    let (email, password) = app.make_user("lock@example.com", DEFAULT_PASSWORD, "general");
    for _ in 0..auth::MAX_FAILED_LOGINS {
        login(&app, json!({"email": email, "password": "wrong-one"}));
    }
    // Another app instance reads the same document.
    assert!(auth::load_throttle()
        .unwrap()
        .contains_key("lock@example.com"));
    assert_eq!(
        login(&app, json!({"email": email, "password": password})).status,
        429
    );
}

/// `_enable_2fa`: (headers, secret, recovery codes).
fn enable_2fa(app: &TestApp, email: &str, password: &str) -> (Headers, String, Vec<String>) {
    let headers = app.login_headers(email, password);
    let secret = str_of(
        &app.post("/api/auth/2fa/setup")
            .headers(&headers)
            .send()
            .json()["secret"],
    );
    let codes = strings(
        &app.post("/api/auth/2fa/enable")
            .json(json!({"code": code(&secret, 0)}))
            .headers(&headers)
            .send()
            .json()["recovery_codes"],
    );
    (headers, secret, codes)
}

#[test]
fn test_recovery_codes_need_the_authenticator_when_2fa_is_on() {
    let app = TestApp::new();
    let (email, password) = app.make_user("both@example.com", DEFAULT_PASSWORD, "general");
    let (_, secret, codes) = enable_2fa(&app, &email, &password);
    assert_eq!(codes[0].replace('-', "").len(), 12);
    let alone = app
        .post("/api/auth/reset-with-code")
        .json(json!({"email": email, "recovery_code": codes[0], "new_password": "new-pass-123"}))
        .send();
    assert_eq!(alone.status, 400);
    let both = app
        .post("/api/auth/reset-with-code")
        .json(
            json!({"email": email, "recovery_code": codes[0], "new_password": "new-pass-123",
                     "otp": code(&secret, 1)}),
        )
        .send();
    assert_eq!(both.status, 200);
}

#[test]
fn test_turning_2fa_off_needs_a_code_and_drops_recovery_codes() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let (email, password) = app.make_user("off@example.com", DEFAULT_PASSWORD, "general");
    let (_headers, secret, codes) = enable_2fa(&app, &email, &password);
    let signed_in = login(
        &app,
        json!({"email": email, "password": password, "otp": code(&secret, 1)}),
    )
    .json();
    let headers = bearer(signed_in["token"].as_str().unwrap());
    let wrong_pw = app
        .post("/api/auth/2fa/disable")
        .json(json!({"password": "nope-nope", "code": code(&secret, 0)}))
        .headers(&headers)
        .send();
    assert_eq!(wrong_pw.status, 400); // not 401: the session stays valid
    assert_eq!(
        app.post("/api/auth/2fa/disable")
            .json(json!({"password": password, "code": "000000"}))
            .headers(&headers)
            .send()
            .status,
        400
    );
    assert_eq!(
        app.post("/api/auth/recovery-codes")
            .json(json!({"password": "nope-nope"}))
            .headers(&headers)
            .send()
            .status,
        400
    );
    // Admin turns it off (lost phone): the old code sheet stops working too.
    assert_eq!(
        app.delete(&format!("/api/users/{email}/2fa"))
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    let res = app
        .post("/api/auth/reset-with-code")
        .json(json!({"email": email, "recovery_code": codes[1], "new_password": "taken-over-1"}))
        .send();
    assert_eq!(res.status, 400);
}

#[test]
fn test_forgot_is_rate_limited_and_kept_out_of_the_main_log() {
    let app = TestApp::new();
    let _admin_headers = app.admin_headers();
    let (email, _) = app.make_user("flood@example.com", DEFAULT_PASSWORD, "general");
    app.setenv("SMTP_HOST", "smtp.example.com");
    app.setenv("APP_BASE_URL", "https://soil.example.com");
    app.capture_mails();
    for _ in 0..6 {
        assert_eq!(
            app.post("/api/auth/forgot")
                .json(json!({"email": email}))
                .send()
                .status,
            200
        );
    }
    assert_eq!(app.mails().len(), auth::RESET_MAILS_PER_HOUR);
    assert!(!audit::load(audit::DOC)
        .unwrap()
        .iter()
        .any(|e| str_of(&e["action"]).starts_with("account.reset")));
    assert!(audit::list_events(None, None, 200, false)
        .unwrap()
        .iter()
        .any(|e| e["action"] == "account.reset_email_sent"));
}
