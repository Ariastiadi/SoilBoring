//! Accounts for administrators, the staff directory and account requests (port of
//! `routers/users.py`), under `/api/users`.
//!
//! The `{email:path}` routes of the Python router are matched in the same order here: a path
//! that only matches with another method answers 405 before the session is checked.

use axum::extract::{OriginalUri, Path};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::app::{method_not_allowed, AppState};
use crate::auth::{self, AdminUser, CurrentUser};
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{JsonBody, Validator};
use crate::{audit, records, signup};

const ROLES: [&str; 6] = ["admin", "manager", "general", "lab", "finance", "client"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/users", get(get_users).post(add_user))
        .route(
            "/api/users/directory",
            get(directory)
                .post(|h: HeaderMap, u: OriginalUri, b: JsonBody| {
                    by_path_post(h, u, "directory".into(), b)
                })
                .put(|h: HeaderMap, u: OriginalUri, b: JsonBody| {
                    by_path_put(h, u, "directory".into(), b)
                })
                .delete(|h: HeaderMap, u: OriginalUri| by_path_delete(h, u, "directory".into())),
        )
        .route(
            "/api/users/requests",
            get(account_requests)
                .post(|h: HeaderMap, u: OriginalUri, b: JsonBody| {
                    by_path_post(h, u, "requests".into(), b)
                })
                .put(|h: HeaderMap, u: OriginalUri, b: JsonBody| {
                    by_path_put(h, u, "requests".into(), b)
                })
                .delete(|h: HeaderMap, u: OriginalUri| by_path_delete(h, u, "requests".into())),
        )
        .route(
            "/api/users/{*rest}",
            get(|| async { method_not_allowed() })
                .post(
                    |h: HeaderMap, u: OriginalUri, Path(rest): Path<String>, b: JsonBody| {
                        by_path_post(h, u, rest, b)
                    },
                )
                .put(
                    |h: HeaderMap, u: OriginalUri, Path(rest): Path<String>, b: JsonBody| {
                        by_path_put(h, u, rest, b)
                    },
                )
                .delete(|h: HeaderMap, u: OriginalUri, Path(rest): Path<String>| {
                    by_path_delete(h, u, rest)
                }),
        )
}

/// Client records a client account is linked to; each must exist.
fn check_clients(client_ids: &[String]) -> AppResult<Vec<String>> {
    for cid in client_ids {
        match records::get_record("clients", cid) {
            Ok(_) => {}
            Err(AppError::NotFound) => {
                return Err(AppError::http(422, "The chosen client no longer exists"))
            }
            Err(err) => return Err(err),
        }
    }
    Ok(client_ids.to_vec())
}

async fn get_users(_admin: AdminUser) -> AppResult<Json<Value>> {
    blocking(|| Ok(Json(Value::Array(auth::list_users()?)))).await
}

/// Names to choose from (project leader, engineer, ...): emails and roles only.
async fn directory(_user: CurrentUser) -> AppResult<Json<Value>> {
    blocking(|| {
        let users = auth::list_users()?;
        // Client accounts are not staff: they are never chosen as engineer, reviewer and so on.
        Ok(Json(Value::Array(
            users
                .into_iter()
                .filter(|u| u["role"] != "client")
                .map(|u| json!({"email": u["email"], "role": u["role"]}))
                .collect(),
        )))
    })
    .await
}

async fn add_user(
    AdminUser(admin): AdminUser,
    body: JsonBody,
) -> AppResult<(StatusCode, Json<Value>)> {
    let mut v = Validator::body(body)?;
    let email = v.email("email");
    let password = v.str("password", auth::MIN_PASSWORD_LENGTH, 256);
    let role = v.literal("role", &ROLES);
    let client_ids = v.str_list("client_ids", 50, false);
    v.finish()?;
    blocking(move || {
        let links = if role == "client" {
            check_clients(&client_ids)?
        } else {
            Vec::new()
        };
        let (email, role) = auth::create_user(&email, &password, &role)?;
        if !links.is_empty() {
            auth::set_client_links(&email, &links)?;
        }
        audit::record(
            &admin.email,
            "user.created",
            &email,
            Some(json!({"role": [null, role]})),
            false,
        );
        Ok((
            StatusCode::CREATED,
            Json(json!({"email": email, "role": role, "client_ids": links})),
        ))
    })
    .await
}

/// Open requests from the sign-in page, oldest first.
async fn account_requests(_admin: AdminUser) -> AppResult<Json<Value>> {
    blocking(|| Ok(Json(Value::Array(signup::pending()?)))).await
}

async fn by_path_post(
    headers: HeaderMap,
    uri: OriginalUri,
    rest: String,
    body: JsonBody,
) -> Response {
    let result: AppResult<Response> = async {
        let Some(email) = rest
            .strip_prefix("requests/")
            .and_then(|r| r.strip_suffix("/approve"))
        else {
            return Ok(method_not_allowed());
        };
        let admin = auth::admin_from_headers(&headers, uri.path()).await?;
        let mut v = Validator::body(body)?;
        let role = v.literal("role", &ROLES);
        let client_ids = v.str_list("client_ids", 50, false);
        v.finish()?;
        let email = email.to_string();
        blocking(move || {
            let links = if role == "client" {
                check_clients(&client_ids)?
            } else {
                Vec::new()
            };
            let created = signup::approve(&email, &role)?;
            let created_email = created["email"].as_str().unwrap_or("").to_string();
            if !links.is_empty() {
                auth::set_client_links(&created_email, &links)?;
            }
            audit::record(
                &admin.email,
                "user.request_approved",
                &created_email,
                Some(json!({"role": [null, created["role"]]})),
                false,
            );
            Ok((StatusCode::CREATED, Json(created)).into_response())
        })
        .await
    }
    .await;
    result.unwrap_or_else(IntoResponse::into_response)
}

async fn by_path_put(
    headers: HeaderMap,
    uri: OriginalUri,
    rest: String,
    body: JsonBody,
) -> Response {
    let result: AppResult<Response> = async {
        if let Some(email) = rest.strip_suffix("/clients") {
            let admin = auth::admin_from_headers(&headers, uri.path()).await?;
            let mut v = Validator::body(body)?;
            let client_ids = v.str_list("client_ids", 50, true);
            v.finish()?;
            let email = email.to_string();
            return blocking(move || {
                let out = auth::set_client_links(&email, &check_clients(&client_ids)?)?;
                let target = out["email"].as_str().unwrap_or("").to_string();
                audit::record(
                    &admin.email,
                    "user.clients_linked",
                    &target,
                    Some(json!({"client_ids": out["client_ids"]})),
                    false,
                );
                Ok(Json(out).into_response())
            })
            .await;
        }
        if let Some(email) = rest.strip_suffix("/password") {
            let admin = auth::admin_from_headers(&headers, uri.path()).await?;
            let mut v = Validator::body(body)?;
            let password = v.str("password", auth::MIN_PASSWORD_LENGTH, 256);
            v.finish()?;
            let email = email.to_string();
            return blocking(move || {
                auth::set_password(&email, &password)?;
                audit::record(&admin.email, "user.password_reset", &email, None, false);
                Ok(Json(json!({"status": "updated"})).into_response())
            })
            .await;
        }
        Ok(method_not_allowed())
    }
    .await;
    result.unwrap_or_else(IntoResponse::into_response)
}

async fn by_path_delete(headers: HeaderMap, uri: OriginalUri, rest: String) -> Response {
    let result: AppResult<Response> = async {
        let admin = auth::admin_from_headers(&headers, uri.path()).await?;
        blocking(move || {
            if let Some(email) = rest.strip_prefix("requests/") {
                signup::reject(email)?;
                audit::record(&admin.email, "user.request_rejected", email, None, false);
                return Ok(Json(json!({"status": "rejected"})).into_response());
            }
            if let Some(email) = rest.strip_suffix("/2fa") {
                // For a user who lost their phone and their recovery codes.
                auth::disable_totp(email)?;
                audit::record(&admin.email, "user.2fa_reset", email, None, false);
                return Ok(Json(json!({"status": "disabled"})).into_response());
            }
            auth::delete_user(&rest, Some(&admin.email))?;
            audit::record(&admin.email, "user.deleted", &rest, None, false);
            Ok(Json(json!({"status": "deleted"})).into_response())
        })
        .await
    }
    .await;
    result.unwrap_or_else(IntoResponse::into_response)
}
