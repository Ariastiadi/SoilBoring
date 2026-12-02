//! The one error type of the server and its HTTP answer.
//!
//! Python raised `HTTPException(status, detail)` in routers and a few domain exceptions that the
//! routers mapped to statuses (`RecordError` → 422, `ConflictError` → 409, `NotFound` → 404,
//! `WorkflowError` → 409). Here every layer returns [`AppError`]; its response is the FastAPI
//! body `{"detail": ...}` with the same status, so the interface (which translates messages by
//! their exact English text) sees the same answers.

use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::calcbase::CalcError;
use crate::docstore::StoreError;

#[derive(Debug, Clone, thiserror::Error)]
pub enum AppError {
    /// `HTTPException(status_code, detail, headers)`.
    #[error("{status}: {detail}")]
    Http {
        status: StatusCode,
        detail: Value,
        headers: Vec<(&'static str, String)>,
    },
    /// Input that cannot be stored or calculated (422), e.g. `records.RecordError`.
    #[error("{0}")]
    Invalid(String),
    /// Changed by someone else, still referenced, or not allowed in this state (409).
    #[error("{0}")]
    Conflict(String),
    /// `records.NotFound`: answered `404 {"detail": "Not Found"}`.
    #[error("Not Found")]
    NotFound,
    /// A bug or an unavailable store: logged, answered 500 "Internal Server Error".
    #[error("{0}")]
    Internal(String),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    /// `HTTPException(status_code=status, detail=detail)`.
    pub fn http(status: u16, detail: impl Into<String>) -> Self {
        AppError::Http {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            detail: Value::String(detail.into()),
            headers: Vec::new(),
        }
    }

    /// An HTTP error whose detail is any JSON value (e.g. FastAPI's validation list).
    pub fn http_value(status: u16, detail: Value) -> Self {
        AppError::Http {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            detail,
            headers: Vec::new(),
        }
    }

    /// Adds a response header (e.g. `Retry-After`).
    pub fn with_header(self, name: &'static str, value: impl Into<String>) -> Self {
        match self {
            AppError::Http {
                status,
                detail,
                mut headers,
            } => {
                headers.push((name, value.into()));
                AppError::Http {
                    status,
                    detail,
                    headers,
                }
            }
            other => other,
        }
    }

    pub fn not_found() -> Self {
        AppError::http(404, "Not Found")
    }

    pub fn internal(message: impl std::fmt::Display) -> Self {
        AppError::Internal(message.to_string())
    }

    /// The HTTP status of this error.
    pub fn status(&self) -> StatusCode {
        match self {
            AppError::Http { status, .. } => *status,
            AppError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The `detail` text (for errors whose detail is a string).
    pub fn detail_text(&self) -> String {
        match self {
            AppError::Http {
                detail: Value::String(s),
                ..
            } => s.clone(),
            AppError::Http { detail, .. } => detail.to_string(),
            AppError::Invalid(s) | AppError::Conflict(s) | AppError::Internal(s) => s.clone(),
            AppError::NotFound => "Not Found".into(),
        }
    }
}

impl From<StoreError> for AppError {
    fn from(err: StoreError) -> Self {
        AppError::Internal(err.to_string())
    }
}

impl From<CalcError> for AppError {
    fn from(err: CalcError) -> Self {
        AppError::Invalid(err.0)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        AppError::Internal(format!("invalid stored JSON: {err}"))
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let AppError::Internal(message) = &self {
            tracing::error!("internal error: {message}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(
                    axum::http::header::CONTENT_TYPE,
                    "text/plain; charset=utf-8",
                )],
                "Internal Server Error",
            )
                .into_response();
        }
        let status = self.status();
        let (detail, headers) = match self {
            AppError::Http {
                detail, headers, ..
            } => (detail, headers),
            other => (Value::String(other.detail_text()), Vec::new()),
        };
        let mut response = (status, axum::Json(json!({ "detail": detail }))).into_response();
        for (name, value) in headers {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                response.headers_mut().insert(name, value);
            }
        }
        response
    }
}

/// Runs blocking domain code (document store, password hashing, calculations) on the blocking
/// thread pool. Every handler calls the domain layer through this.
pub async fn blocking<T, F>(f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(result) => result,
        Err(err) => Err(AppError::Internal(format!("task failed: {err}"))),
    }
}
