//! Test-only endpoints, mounted only when `SOILBORING_TESTING=1`. They let the Python test suite
//! drive the Rust server like it drives the Python app in-process: change environment variables
//! (`monkeypatch.setenv`), collect the mails the server "sent", and drop in-memory state.

use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::error::{AppError, AppResult};
use crate::validate::JsonBody;
use crate::{config, mailer};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/__test__/reset", post(reset))
        .route("/api/__test__/env", post(set_env))
        .route("/api/__test__/mails", get(mails))
}

/// Drops every in-memory state: environment overrides and the mail outbox.
async fn reset() -> Json<Value> {
    config::clear_test_overrides();
    mailer::take_outbox();
    crate::analytics::clear_ai_cache();
    Json(json!({"status": "ok"}))
}

/// `{"NAME": "value" | null, ...}`: sets or unsets environment variables for this server.
async fn set_env(body: JsonBody) -> AppResult<Json<Value>> {
    let Some(Value::Object(vars)) = body.0 else {
        return Err(AppError::http(422, "Send an object"));
    };
    for (name, value) in vars {
        config::set_test_override(&name, value.as_str().map(str::to_string));
    }
    Ok(Json(json!({"status": "ok"})))
}

/// The mails sent since the last call: `[{"to", "subject", "body"}]`.
async fn mails() -> Json<Value> {
    Json(Value::Array(mailer::take_outbox()))
}
