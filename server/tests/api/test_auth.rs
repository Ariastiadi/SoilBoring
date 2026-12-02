//! Port of `backend/tests/test_auth.py`.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use soilboring_server::{auth, docstore};

use crate::common::*;

fn post_login(app: &TestApp, email: &str, password: &str) -> TestResponse {
    app.post("/api/auth/login")
        .json(json!({"email": email, "password": password}))
        .send()
}

fn stored_password() -> String {
    let text = docstore::read_text(auth::USERS_DOC).unwrap().unwrap();
    let users: Value = serde_json::from_str(&text).unwrap();
    str_of(&users[0]["password"])
}

fn roles() -> Vec<String> {
    auth::list_users()
        .unwrap()
        .iter()
        .map(|u| str_of(&u["role"]))
        .collect()
}

#[test]
fn test_login_success_and_me() {
    let app = TestApp::new();
    let (email, password) = app.make_user("a@example.com", DEFAULT_PASSWORD, "admin");
    let headers = app.login_headers(&email, &password);
    let me = app.get("/api/auth/me").headers(&headers).send();
    assert_eq!(me.status, 200);
    assert_eq!(
        me.json(),
        json!({"email": "a@example.com", "role": "admin", "totp_enabled": false, "recovery_codes_left": 0})
    );
}

#[test]
fn test_wrong_password_and_unknown_user_look_the_same() {
    let app = TestApp::new();
    app.make_general("a@example.com");
    let bad_pw = post_login(&app, "a@example.com", "nope-nope-1");
    let unknown = post_login(&app, "ghost@example.com", "nope-nope-1");
    assert_eq!(bad_pw.status, 401);
    assert_eq!(unknown.status, 401);
    assert_eq!(bad_pw.json(), unknown.json());
}

#[test]
fn test_login_is_throttled_after_repeated_failures() {
    let app = TestApp::new();
    app.make_general("a@example.com");
    for _ in 0..auth::MAX_FAILED_LOGINS {
        assert_eq!(post_login(&app, "a@example.com", "bad-bad-bad").status, 401);
    }
    let blocked = post_login(&app, "a@example.com", "correct-horse-1");
    assert_eq!(blocked.status, 429);
    assert!(blocked.h("Retry-After").parse::<i64>().unwrap() > 0);
}

#[test]
fn test_successful_login_resets_failure_counter() {
    let app = TestApp::new();
    app.make_general("a@example.com");
    for _ in 0..auth::MAX_FAILED_LOGINS - 1 {
        post_login(&app, "a@example.com", "bad-bad-bad");
    }
    assert_eq!(
        post_login(&app, "a@example.com", "correct-horse-1").status,
        200
    );
    assert_eq!(post_login(&app, "a@example.com", "bad-bad-bad").status, 401);
}

#[test]
fn test_legacy_sha256_hash_still_works_and_is_upgraded() {
    let app = TestApp::new();
    let salt = "c18ef9cb596f199c";
    let digest: String = Sha256::digest(format!("{salt}old-password-1").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let users = json!([
        {"email": "legacy@example.com", "password": format!("sha256${salt}${digest}"), "role": "admin"}
    ]);
    docstore::write_text(auth::USERS_DOC, &users.to_string(), false).unwrap();
    app.login_headers("legacy@example.com", "old-password-1");
    assert!(stored_password().starts_with("pbkdf2_sha256$"));
    app.login_headers("legacy@example.com", "old-password-1");
}

#[test]
fn test_plaintext_entry_is_upgraded_to_a_hash() {
    let app = TestApp::new();
    let users = json!([{"email": "p@example.com", "password": "plain-secret-1", "role": "admin"}]);
    docstore::write_text(auth::USERS_DOC, &users.to_string(), false).unwrap();
    app.login_headers("p@example.com", "plain-secret-1");
    assert!(stored_password().starts_with("pbkdf2_sha256$"));
}

#[test]
fn test_tampered_and_expired_tokens_are_rejected() {
    let app = TestApp::new();
    let (email, password) = app.make_general("a@example.com");
    let headers = app.login_headers(&email, &password);
    let token = headers[0].1.split_whitespace().nth(1).unwrap().to_string();
    let (_encoded, signature) = token.rsplit_once('.').unwrap();
    let forged = auth::encode_payload(&json!({"email": "a@example.com", "exp": 9999999999i64}))
        + "."
        + signature;
    for bad in [forged, format!("{token}x"), "garbage".into(), String::new()] {
        let res = app.get("/api/auth/me").headers(&bearer(&bad)).send();
        assert_eq!(res.status, 401);
    }
    let expired = auth::encode_payload(&json!({"email": "a@example.com", "exp": 1}));
    let res = app
        .get("/api/auth/me")
        .headers(&bearer(&format!("{expired}.{}", auth::sign(&expired))))
        .send();
    assert_eq!(res.status, 401);
}

#[test]
fn test_weak_or_default_secret_is_refused() {
    let app = TestApp::new();
    for weak in ["change-me-please", "short"] {
        app.setenv("AUTH_TOKEN_SECRET", weak);
        assert!(auth::resolve_token_secret().is_err());
    }
}

#[test]
fn test_secret_is_generated_and_persisted_when_missing() {
    let app = TestApp::new();
    app.delenv("AUTH_TOKEN_SECRET");
    docstore::delete(auth::SECRET_DOC).unwrap();
    let first = auth::resolve_token_secret().unwrap();
    assert!(first.chars().count() >= 32);
    assert_eq!(auth::resolve_token_secret().unwrap(), first);
    docstore::delete(auth::SECRET_DOC).unwrap();
}

#[test]
fn test_bootstrap_admin_only_when_no_users() {
    let app = TestApp::new();
    app.setenv("ADMIN_EMAIL", "boss@example.com");
    app.setenv("ADMIN_PASSWORD", "bootstrap-pass-1");
    assert_eq!(
        auth::bootstrap_admin_from_env().unwrap().as_deref(),
        Some("boss@example.com")
    );
    assert_eq!(auth::bootstrap_admin_from_env().unwrap(), None);
    assert_eq!(roles(), ["admin"]);
}

#[test]
fn test_first_run_setup_creates_one_admin_then_closes() {
    let app = TestApp::new();
    app.delenv("ADMIN_EMAIL");
    assert_eq!(
        app.get("/api/auth/setup").send().json(),
        json!({"needed": true})
    );
    let short = app
        .post("/api/auth/setup")
        .json(json!({"email": "first@example.com", "password": "short"}))
        .send();
    assert_eq!(short.status, 400);
    let r = app
        .post("/api/auth/setup")
        .json(json!({"email": "First@Example.com", "password": "first-admin-1"}))
        .send();
    assert_eq!(r.status, 201);
    let body = r.json();
    assert_eq!(body["role"], "admin");
    let me = app
        .get("/api/auth/me")
        .headers(&bearer(body["token"].as_str().unwrap()))
        .send();
    assert!(me.status == 200 && me.json()["role"] == "admin");
    assert_eq!(
        app.get("/api/auth/setup").send().json(),
        json!({"needed": false})
    );
    let again = app
        .post("/api/auth/setup")
        .json(json!({"email": "evil@example.com", "password": "evil-admin-1"}))
        .send();
    assert_eq!(again.status, 409);
    let emails: Vec<String> = auth::list_users()
        .unwrap()
        .iter()
        .map(|u| str_of(&u["email"]))
        .collect();
    assert_eq!(emails, ["First@Example.com"]);
}

#[test]
fn test_first_run_setup_respects_admin_email_and_switch() {
    let app = TestApp::new();
    app.setenv("ADMIN_EMAIL", "boss@example.com");
    let wrong = app
        .post("/api/auth/setup")
        .json(json!({"email": "other@example.com", "password": "first-admin-1"}))
        .send();
    assert_eq!(wrong.status, 403);
    assert!(auth::list_users().unwrap().is_empty());
    app.setenv("ALLOW_FIRST_RUN_SETUP", "false");
    assert_eq!(
        app.get("/api/auth/setup").send().json(),
        json!({"needed": false})
    );
    let off = app
        .post("/api/auth/setup")
        .json(json!({"email": "boss@example.com", "password": "first-admin-1"}))
        .send();
    assert_eq!(off.status, 403);
    app.delenv("ALLOW_FIRST_RUN_SETUP");
    let ok = app
        .post("/api/auth/setup")
        .json(json!({"email": "BOSS@example.com", "password": "first-admin-1"}))
        .send();
    assert_eq!(ok.status, 201);
}
