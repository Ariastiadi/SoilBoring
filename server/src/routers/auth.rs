//! Sign-in, first-run setup, account requests, own password, two-step verification and
//! forgotten passwords (port of `routers/auth.py`), under `/api/auth`.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::{background, AppState};
use crate::auth::{self, CurrentUser};
use crate::error::{blocking, AppResult};
use crate::validate::{JsonBody, Validator};
use crate::{audit, config, mailer, py, signup};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/auth/login", post(login))
        .route("/api/auth/setup", get(setup_status).post(first_run_setup))
        .route("/api/auth/me", get(me))
        .route("/api/auth/signup", post(request_account))
        .route("/api/auth/change-password", post(change_password))
        .route("/api/auth/2fa/setup", post(totp_setup))
        .route("/api/auth/2fa/enable", post(totp_enable))
        .route("/api/auth/2fa/disable", post(totp_disable))
        .route("/api/auth/recovery-codes", post(new_recovery_codes))
        .route("/api/auth/reset-with-code", post(reset_by_code))
        .route("/api/auth/forgot", post(forgot))
        .route("/api/auth/reset", post(reset_by_token))
}

/// A new session for an account: `{"token", "email", "role", "expires_in"}`.
fn session(email: &str) -> AppResult<Value> {
    let token = auth::generate_token(email)?;
    let users = auth::load_users()?;
    let user = users.get(&email.to_lowercase());
    let stored_email = user
        .and_then(|u| u.get("email").cloned())
        .unwrap_or_else(|| json!(email));
    let role = user.map(auth::role_of).unwrap_or_else(|| "general".into());
    Ok(
        json!({"token": token, "email": stored_email, "role": role, "expires_in": auth::token_ttl()}),
    )
}

async fn login(body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let email = v.email("email");
    let password = v.str("password", 1, 256);
    let otp = v.opt_str("otp", 32);
    v.finish()?;
    blocking(move || {
        let user = auth::authenticate_user(&email, &password, otp.as_deref(), true)?;
        let email = user.get("email").map(py::str_of).unwrap_or_default();
        session(&email).map(Json)
    })
    .await
}

/// Whether the sign-in page should offer to create the first admin account.
async fn setup_status() -> AppResult<Json<Value>> {
    blocking(|| {
        let needed = auth::first_run_setup_enabled() && auth::setup_needed()?;
        Ok(Json(json!({ "needed": needed })))
    })
    .await
}

async fn first_run_setup(body: JsonBody) -> AppResult<(StatusCode, Json<Value>)> {
    let mut v = Validator::body(body)?;
    let email = v.email("email");
    let password = v.str("password", 1, 256);
    v.finish()?;
    blocking(move || {
        let (email, _) = auth::create_first_admin(&email, &password)?;
        audit::record(&email, "account.first_admin", &email, None, false);
        Ok((StatusCode::CREATED, Json(session(&email)?)))
    })
    .await
}

async fn me(user: CurrentUser) -> AppResult<Json<Value>> {
    blocking(move || {
        Ok(Json(json!({
            "email": user.email, "role": user.role, "totp_enabled": user.totp_enabled,
            "recovery_codes_left": auth::recovery_codes_left(&user.email)?,
        })))
    })
    .await
}

/// The caller's address; behind Vercel or another proxy, the one the proxy saw.
pub struct ClientAddress(pub String);

impl<S: Send + Sync> FromRequestParts<S> for ClientAddress {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let header = |name: &str| {
            parts
                .headers
                .get(name)
                .map(|v| v.as_bytes().iter().map(|b| *b as char).collect::<String>())
                .unwrap_or_default()
        };
        let real = py::strip(&header("x-real-ip")).to_string();
        if !real.is_empty() {
            return Ok(ClientAddress(real));
        }
        let forwarded = header("x-forwarded-for");
        let first = py::strip(forwarded.split(',').next().unwrap_or("")).to_string();
        if !first.is_empty() {
            return Ok(ClientAddress(first));
        }
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_string());
        Ok(ClientAddress(peer.unwrap_or_else(|| "unknown".into())))
    }
}

fn tell_admins(name: &str, email: &str) {
    let Ok(admins) = auth::admin_emails() else {
        return;
    };
    let base = mailer::base_url().unwrap_or_else(|| "None".into());
    for admin in admins {
        mailer::send(
            &admin,
            &format!("{}: account request from {name}", config::producer_name()),
            &format!("{name} <{email}> asked for an account.\n\nApprove it with a role, or reject it, under Users:\n{base}/\n"),
        );
    }
}

/// Asks for an account. Nobody can sign in until an administrator approves the request.
async fn request_account(
    address: ClientAddress,
    body: JsonBody,
) -> AppResult<(StatusCode, Json<Value>)> {
    let mut v = Validator::body(body)?;
    let email = v.email("email");
    let password = v.str("password", 1, 256);
    let name = v.str("name", 1, 120);
    let department = v.str_or("department", "other", 0, 20);
    let note = v.str_or("note", "", 0, 300);
    v.finish()?;
    let source = address.0;
    let (created, email, name) = blocking(move || {
        let created = signup::submit(&email, &password, &name, &department, &note, &source)?;
        if created {
            audit::record(&email, "account.requested", &email, None, true);
        }
        Ok((created, email, name))
    })
    .await?;
    if created && mailer::email_enabled() {
        let name = py::collapse_ws(&name);
        background(move || tell_admins(&name, &email)).await;
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"status": "pending"}))))
}

async fn change_password(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let current = v.str("current_password", 1, 256);
    let new = v.str("new_password", 1, 256);
    v.finish()?;
    blocking(move || {
        auth::change_own_password(&user.email, &current, &new)?;
        audit::record(
            &user.email,
            "account.password_changed",
            &user.email,
            None,
            false,
        );
        // Old tokens (this browser and any other device) are now invalid; hand out a fresh one.
        Ok(Json(session(&user.email)?))
    })
    .await
}

async fn totp_setup(user: CurrentUser) -> AppResult<Json<Value>> {
    blocking(move || {
        Ok(Json(auth::start_totp_setup(
            &user.email,
            &config::producer_name(),
        )?))
    })
    .await
}

async fn totp_enable(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let code = v.str("code", 1, 32);
    v.finish()?;
    blocking(move || {
        let codes = auth::confirm_totp_setup(&user.email, &code)?;
        audit::record(&user.email, "account.2fa_enabled", &user.email, None, false);
        Ok(Json(json!({"recovery_codes": codes})))
    })
    .await
}

/// Needs the password and a current authenticator code (a stolen session is not enough).
async fn totp_disable(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let password = v.str("password", 1, 256);
    let code = v.str("code", 6, 16);
    v.finish()?;
    blocking(move || {
        auth::confirm_password(&user.email, &password)?;
        auth::verify_current_totp(&user.email, &code)?;
        auth::disable_totp(&user.email)?;
        audit::record(
            &user.email,
            "account.2fa_disabled",
            &user.email,
            None,
            false,
        );
        Ok(Json(json!({"status": "disabled"})))
    })
    .await
}

async fn new_recovery_codes(user: CurrentUser, body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let password = v.str("password", 1, 256);
    v.finish()?;
    blocking(move || {
        auth::confirm_password(&user.email, &password)?;
        let codes = auth::regenerate_recovery_codes(&user.email)?;
        audit::record(
            &user.email,
            "account.recovery_codes_created",
            &user.email,
            None,
            false,
        );
        Ok(Json(json!({"recovery_codes": codes})))
    })
    .await
}

async fn reset_by_code(body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let email = v.email("email");
    let code = v.str("recovery_code", 4, 32);
    let new_password = v.str("new_password", 1, 256);
    let otp = v.opt_str("otp", 16);
    v.finish()?;
    blocking(move || {
        auth::reset_with_recovery_code(&email, &code, &new_password, otp.as_deref())?;
        audit::record(
            &email,
            "account.password_reset_with_code",
            &email,
            None,
            false,
        );
        Ok(Json(json!({"status": "updated"})))
    })
    .await
}

fn send_reset_mail(email: &str) {
    let Ok(Some(token)) = auth::make_reset_token(email) else {
        return;
    };
    let base = mailer::base_url().unwrap_or_else(|| "None".into());
    let link = format!("{base}/#reset={token}");
    let sent = mailer::send(
        email,
        &format!("{}: reset your password", config::producer_name()),
        &format!(
            "Someone asked to reset the password of your account.\n\nOpen this link within 30 minutes to choose a new password:\n{link}\n\nIf this was not you, ignore this email; your password stays the same.\n"
        ),
    );
    let action = if sent {
        "account.reset_email_sent"
    } else {
        "account.reset_email_failed"
    };
    audit::record(email, action, email, None, true);
}

/// Emails a reset link when email is configured. The answer is the same, and equally fast,
/// whether or not the account exists: the mail is sent after the response.
async fn forgot(body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let email = v.email("email");
    v.finish()?;
    let enabled = mailer::email_enabled();
    let allowed = if enabled {
        let email = email.clone();
        blocking(move || auth::allow_reset_email(&email)).await?
    } else {
        false
    };
    if enabled && allowed {
        background(move || send_reset_mail(&email)).await;
    }
    Ok(Json(
        json!({"status": "ok", "email_enabled": mailer::email_enabled()}),
    ))
}

async fn reset_by_token(body: JsonBody) -> AppResult<Json<Value>> {
    let mut v = Validator::body(body)?;
    let token = v.str("token", 10, 2000);
    let new_password = v.str("new_password", 1, 256);
    v.finish()?;
    blocking(move || {
        let email = auth::reset_with_token(&token, &new_password)?;
        audit::record(
            &email,
            "account.password_reset_by_email",
            &email,
            None,
            false,
        );
        Ok(Json(json!({"status": "updated"})))
    })
    .await
}
