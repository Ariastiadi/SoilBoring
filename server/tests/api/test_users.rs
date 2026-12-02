//! Port of `backend/tests/test_users.py`.

use serde_json::json;
use soilboring_server::auth;
use soilboring_server::error::AppError;

use crate::common::*;

#[test]
fn test_user_endpoints_require_admin() {
    let app = TestApp::new();
    let general_headers = app.general_headers();
    assert_eq!(app.get("/api/users").send().status, 401);
    assert_eq!(
        app.get("/api/users")
            .headers(&general_headers)
            .send()
            .status,
        403
    );
    let res = app
        .post("/api/users")
        .headers(&general_headers)
        .json(json!({"email": "x@example.com", "password": "longenough1", "role": "general"}))
        .send();
    assert_eq!(res.status, 403);
}

#[test]
fn test_admin_can_create_list_and_delete() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/users")
        .headers(&admin_headers)
        .json(json!({"email": "new@example.com", "password": "longenough1", "role": "general"}))
        .send();
    assert_eq!(res.status, 201);
    let emails = pluck(
        &app.get("/api/users").headers(&admin_headers).send().json(),
        "email",
    );
    assert!(emails.contains(&"new@example.com".to_string()));
    assert_eq!(
        app.delete("/api/users/new@example.com")
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
}

#[test]
fn test_short_password_rejected() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/users")
        .headers(&admin_headers)
        .json(json!({"email": "new@example.com", "password": "short", "role": "general"}))
        .send();
    assert_eq!(res.status, 422);
}

#[test]
fn test_admin_cannot_delete_self_or_last_admin() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .delete("/api/users/admin@example.com")
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 400);
}

#[test]
fn test_last_admin_is_protected_even_without_self_check() {
    let app = TestApp::new();
    app.admin_headers();
    app.make_general("worker@example.com");
    // No acting user: only the last-admin rule applies.
    match auth::delete_user("admin@example.com", None) {
        Err(AppError::Http { status, detail, .. }) => {
            assert_eq!(status.as_u16(), 400);
            assert!(str_of(&detail).contains("last admin"));
        }
        other => panic!("expected HTTP 400, got {other:?}"),
    }

    app.make_user("admin2@example.com", DEFAULT_PASSWORD, "admin");
    auth::delete_user("admin@example.com", None).unwrap(); // fine now: another admin remains
    let admins: Vec<String> = auth::list_users()
        .unwrap()
        .iter()
        .filter(|u| u["role"] == "admin")
        .map(|u| str_of(&u["email"]))
        .collect();
    assert_eq!(admins, ["admin2@example.com"]);
}

#[test]
fn test_change_own_password_rotates_sessions() {
    let app = TestApp::new();
    let (email, password) = app.make_general("me@example.com");
    let old = app.login_headers(&email, &password);
    let other_device = app.login_headers(&email, &password);
    let res = app
        .post("/api/auth/change-password")
        .json(json!({"current_password": password, "new_password": "brand-new-pass-1"}))
        .headers(&old)
        .send();
    assert_eq!(res.status, 200);
    let new = bearer(res.json()["token"].as_str().unwrap());
    assert_eq!(app.get("/api/auth/me").headers(&new).send().status, 200);
    assert_eq!(
        app.get("/api/auth/me").headers(&other_device).send().status,
        401
    );
    assert_eq!(
        app.post("/api/auth/login")
            .json(json!({"email": email, "password": password}))
            .send()
            .status,
        401
    );
    app.login_headers(&email, "brand-new-pass-1");
}

#[test]
fn test_change_password_needs_correct_current_and_valid_new() {
    let app = TestApp::new();
    let (email, password) = app.make_general("me2@example.com");
    let h = app.login_headers(&email, &password);
    let bad = app
        .post("/api/auth/change-password")
        .json(json!({"current_password": "nope-nope", "new_password": "brand-new-pass-1"}))
        .headers(&h)
        .send();
    assert_eq!(bad.status, 400);
    assert_eq!(app.get("/api/auth/me").headers(&h).send().status, 200);
    let short = app
        .post("/api/auth/change-password")
        .json(json!({"current_password": password, "new_password": "short"}))
        .headers(&h)
        .send();
    assert_eq!(short.status, 400);
}

#[test]
fn test_admin_can_reset_password_general_cannot() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let general_headers = app.general_headers();
    let res = app
        .put("/api/users/worker@example.com/password")
        .json(json!({"password": "reset-by-admin-1"}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200);
    assert_eq!(
        app.get("/api/auth/me")
            .headers(&general_headers)
            .send()
            .status,
        401
    );

    let gh = app.login_headers("worker@example.com", "reset-by-admin-1");
    let res = app
        .put("/api/users/admin@example.com/password")
        .json(json!({"password": "hijack-attempt-1"}))
        .headers(&gh)
        .send();
    assert_eq!(res.status, 403);
    assert_eq!(
        app.put("/api/users/ghost@example.com/password")
            .json(json!({"password": "whatever-123"}))
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
}

#[test]
fn test_admin_reset_lifts_lockout() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.make_general("locked@example.com");
    let wrong = || {
        app.post("/api/auth/login")
            .json(json!({"email": "locked@example.com", "password": "wrong-pass-x"}))
            .send()
    };
    for _ in 0..auth::MAX_FAILED_LOGINS {
        wrong();
    }
    assert_eq!(wrong().status, 429);
    app.put("/api/users/locked@example.com/password")
        .json(json!({"password": "fresh-pass-123"}))
        .headers(&admin_headers)
        .send();
    app.login_headers("locked@example.com", "fresh-pass-123");
}
