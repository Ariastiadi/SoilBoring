//! AGS4 download of one project's logs (port of `routers/export.py`).

use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{blocking, AppError, AppResult};
use crate::validate::{QueryParams, Validator};
use crate::{ags, details, storage};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/export/ags", get(export_ags))
}

/// Download all logs of one project as an AGS4 (4.1.1) file.
async fn export_ags(_user: CurrentUser, query: QueryParams) -> AppResult<Response> {
    let mut q = Validator::query(&query);
    let project = q.str("project", 1, 200);
    q.finish()?;
    let (filename, content) = blocking(move || {
        let reports = storage::load_reports()?;
        let depth = details::all_details()?;
        ags::build_ags(&project, &reports, None, Some(&depth)).map_err(|err| {
            let status = if err.0.starts_with("No borehole logs") {
                404
            } else {
                409
            };
            AppError::http(status, err.0)
        })
    })
    .await?;
    let mut response = content.into_bytes().into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=us-ascii"),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}
