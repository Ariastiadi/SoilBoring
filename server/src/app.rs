//! The application shell (port of `main.py`): every router mounted under the same paths, the
//! security headers, CORS, body size limit, the JSON error format, `/api/health`, `/api/config`,
//! the built web UI with its cache headers and SPA fallback, and startup.
//!
//! Middleware order matches the Python app (outermost first): `/api/api/...` redirect →
//! security headers → CORS → routes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::AppError;
use crate::{config, mailer, routers, secrets, signup};

/// Largest request body accepted (attachments are at most 5 MB, about 7 MB as base64).
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Same policy as frontend/nginx.conf, used when this server also serves the built UI.
pub const CSP: &str =
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:; \
style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https://tile.openstreetmap.org; \
connect-src 'self' blob: https://huggingface.co https://*.huggingface.co https://*.hf.co \
https://cdn.jsdelivr.net; frame-ancestors 'none'; base-uri 'self'";

const API_DOC_PATHS: [&str; 4] = ["/docs", "/docs/oauth2-redirect", "/redoc", "/openapi.json"];
const DEFAULT_CORS_ORIGINS: &str = "http://localhost:5173,http://127.0.0.1:5173";

/// Shared state of the HTTP layer. Domain code does not need it (the document store and the
/// settings are process-wide, like the Python modules).
#[derive(Clone, Debug)]
pub struct AppState {
    /// The built UI (`FRONTEND_DIST`, or `frontend/dist` on Vercel), when it has an index.html.
    pub ui_dir: Option<Arc<PathBuf>>,
    /// Browser origins allowed to call the API cross-origin (`CORS_ORIGINS`, `*` refused).
    pub cors_origins: Arc<Vec<String>>,
}

impl AppState {
    pub fn from_env() -> Self {
        let raw = std::env::var("CORS_ORIGINS").unwrap_or_else(|_| DEFAULT_CORS_ORIGINS.into());
        let cors_origins = raw
            .split(',')
            .map(|o| crate::py::strip(o).to_string())
            .filter(|o| !o.is_empty() && o != "*")
            .collect();
        AppState {
            ui_dir: ui_dir_from_env().map(Arc::new),
            cors_origins: Arc::new(cors_origins),
        }
    }
}

/// Single-service deployments serve the built UI from `FRONTEND_DIST`; on Vercel it is
/// `frontend/dist` next to the server.
pub fn ui_dir_from_env() -> Option<PathBuf> {
    let dir = std::fs::canonicalize(ui_dir_configured()?).ok()?;
    dir.join("index.html").is_file().then_some(dir)
}

/// The configured UI folder as an absolute path (whether or not it exists).
pub fn ui_dir_configured() -> Option<PathBuf> {
    let mut configured =
        crate::py::strip(&std::env::var("FRONTEND_DIST").unwrap_or_default()).to_string();
    if configured.is_empty() && std::env::var("VERCEL").is_ok_and(|v| !v.is_empty()) {
        configured = "frontend/dist".into();
    }
    if configured.is_empty() {
        return None;
    }
    let path = PathBuf::from(configured);
    Some(
        std::fs::canonicalize(&path)
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(path)),
    )
}

/// The whole application.
pub fn build(state: AppState) -> Router {
    let mut api = Router::new()
        .merge(routers::auth::router())
        .merge(routers::users::router())
        .merge(routers::records::router())
        .merge(routers::workflow::router())
        .merge(routers::worksheets::router())
        .merge(routers::audit::router())
        .merge(routers::erp_ops::router())
        .merge(routers::erp_work::router())
        .merge(routers::erp_commercial::router())
        .merge(routers::dashboard::router())
        .merge(routers::data_checks::router())
        .merge(routers::ai::router())
        .merge(routers::client_reports::router())
        .merge(routers::reports::router())
        .merge(routers::summaries::router())
        .merge(routers::export::router())
        .merge(routers::boreholes::router())
        .merge(routers::ags_import::router())
        .route("/api/health", get(health))
        .route("/api/config", get(public_config));
    if config::testing() {
        api = api.merge(routers::testing::router());
    }
    api.method_not_allowed_fallback(|| async { method_not_allowed() })
        .fallback(fallback)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), cors))
        .layer(middleware::from_fn(security_headers))
        .layer(middleware::from_fn(dedupe_api_prefix))
        .with_state(state)
}

/// `405 {"detail": "Method Not Allowed"}`.
pub fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({"detail": "Method Not Allowed"})),
    )
        .into_response()
}

/// Work done after the response in Python (`BackgroundTasks`), e.g. sending mail. In the test
/// suite it runs before the response, so the tests see its effects at once.
pub async fn background(f: impl FnOnce() + Send + 'static) {
    if config::testing() {
        let _ = tokio::task::spawn_blocking(f).await;
    } else {
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(f).await;
        });
    }
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

/// Non-secret settings the UI needs before sign-in (shown on the login page).
async fn public_config() -> Result<Json<Value>, AppError> {
    let signup = crate::error::blocking(|| Ok(signup::enabled())).await?;
    Ok(Json(json!({
        "org_name": config::org_name(),
        "app_name": config::APP_NAME,
        "ai_server": config::ai_server_configured(),
        "email_reset": mailer::email_enabled(),
        "signup": signup,
    })))
}

// --------------------------------------------------------------------------- middleware

/// Some clients may still call /api/api/...; redirect them to the correct path.
async fn dedupe_api_prefix(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if let Some(rest) = path.strip_prefix("/api/api/") {
        let mut location = format!("/api/{rest}");
        if let Some(query) = req.uri().query() {
            location = format!("{location}?{query}");
        }
        let mut response = StatusCode::TEMPORARY_REDIRECT.into_response();
        if let Ok(value) = HeaderValue::from_str(&location) {
            response.headers_mut().insert(header::LOCATION, value);
        }
        return response;
    }
    next.run(req).await
}

fn set_default(headers: &mut HeaderMap, name: HeaderName, value: &'static str) {
    if !headers.contains_key(&name) {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

async fn security_headers(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let mut response = next.run(req).await;
    let ok = response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED;
    let headers = response.headers_mut();
    set_default(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set_default(headers, header::REFERRER_POLICY, "no-referrer");
    if path.starts_with("/api/") || path == "/api" {
        set_default(headers, header::CACHE_CONTROL, "no-store");
    } else if path.starts_with("/assets/") {
        // Hashed build files never change. A missing one must not be cached for a year.
        set_default(
            headers,
            header::CACHE_CONTROL,
            if ok {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            },
        );
    } else if !API_DOC_PATHS.contains(&path.as_str()) {
        set_default(headers, header::CACHE_CONTROL, "no-cache");
        set_default(headers, header::X_FRAME_OPTIONS, "DENY");
        set_default(headers, header::CONTENT_SECURITY_POLICY, CSP);
        // Cross-origin isolation lets the on-device AI use several CPU threads.
        set_default(
            headers,
            HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        );
        set_default(
            headers,
            HeaderName::from_static("cross-origin-embedder-policy"),
            "require-corp",
        );
    }
    response
}

const CORS_METHODS: [&str; 5] = ["GET", "POST", "PUT", "DELETE", "OPTIONS"];
const CORS_ALLOW_HEADERS: &str =
    "Accept, Accept-Language, Authorization, Content-Language, Content-Type";

/// Starlette's `CORSMiddleware` with `allow_credentials=False`, the methods above and the
/// `Authorization`/`Content-Type` headers.
async fn cors(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let (origin, request_method, request_headers, private_network) = {
        let text = |name: &str| {
            req.headers()
                .get(name)
                .map(|v| v.as_bytes().iter().map(|b| *b as char).collect::<String>())
        };
        (
            text("origin"),
            text("access-control-request-method"),
            text("access-control-request-headers"),
            text("access-control-request-private-network"),
        )
    };
    let is_options = req.method() == Method::OPTIONS;
    let origins = state.cors_origins.clone();
    let allowed = move |o: &str| origins.iter().any(|a| a == o);
    if let (Some(origin), true, Some(method)) = (origin.as_deref(), is_options, request_method) {
        let mut failures: Vec<&str> = Vec::new();
        let mut response_origin = None;
        if allowed(origin) {
            response_origin = Some(origin.to_string());
        } else {
            failures.push("origin");
        }
        if !CORS_METHODS.contains(&method.as_str()) {
            failures.push("method");
        }
        if let Some(requested) = request_headers {
            let ok = [
                "accept",
                "accept-language",
                "authorization",
                "content-language",
                "content-type",
            ];
            if requested
                .to_lowercase()
                .split(',')
                .any(|h| !ok.contains(&h.trim()))
            {
                failures.push("headers");
            }
        }
        if private_network.is_some() {
            failures.push("private-network");
        }
        let (status, body) = if failures.is_empty() {
            (StatusCode::OK, "OK".to_string())
        } else {
            (
                StatusCode::BAD_REQUEST,
                format!("Disallowed CORS {}", failures.join(", ")),
            )
        };
        let mut response = (
            status,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            body,
        )
            .into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::VARY,
            HeaderValue::from_static("Origin, Access-Control-Request-Method, Access-Control-Request-Headers, Access-Control-Request-Private-Network"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(CORS_ALLOW_HEADERS),
        );
        if let Some(Ok(value)) = response_origin.map(|o| HeaderValue::from_str(&o)) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
        return response;
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    if let Some(origin) = origin.filter(|o| allowed(o)) {
        if let Ok(value) = HeaderValue::from_str(&origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
    }
    let vary: Vec<String> = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect();
    let mut joined = vary;
    joined.push("Origin".into());
    if let Ok(value) = HeaderValue::from_str(&joined.join(", ")) {
        headers.insert(header::VARY, value);
    }
    response
}

// --------------------------------------------------------------------------- the web UI

/// Unknown paths: the web UI (GET/HEAD) when it is built, else `404 {"detail": "Not Found"}`.
async fn fallback(State(state): State<AppState>, method: Method, uri: axum::http::Uri) -> Response {
    let not_found = || AppError::not_found().into_response();
    let Some(ui) = state.ui_dir.clone() else {
        if uri.path() == "/" && (method == Method::GET || method == Method::HEAD) {
            return Json(json!({"status": "ok", "service": "soilboring-ops"})).into_response();
        }
        return not_found();
    };
    if method != Method::GET && method != Method::HEAD {
        return method_not_allowed();
    }
    let raw = uri.path().trim_start_matches('/');
    let full_path = percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .into_owned();
    if full_path == "api" || full_path.starts_with("api/") {
        return not_found();
    }
    let ui_dir = ui.as_path().to_path_buf();
    let wanted = full_path.clone();
    let found = tokio::task::spawn_blocking(move || locate(&ui_dir, &wanted))
        .await
        .ok()
        .flatten();
    if let Some(path) = found {
        return file_response(&ui, &path)
            .await
            .unwrap_or_else(|_| not_found());
    }
    if full_path.starts_with("assets/") {
        // A missing build file must not be answered with the app shell.
        return not_found();
    }
    // Client-side routes all load the app shell.
    file_response(&ui, &ui.join("index.html"))
        .await
        .unwrap_or_else(|_| not_found())
}

/// The file for a UI path, only when it is a regular file strictly inside the UI folder.
fn locate(ui: &Path, full_path: &str) -> Option<PathBuf> {
    if full_path.is_empty() || full_path.contains('\0') {
        return None;
    }
    let candidate = std::fs::canonicalize(ui.join(full_path)).ok()?;
    (candidate.is_file() && candidate != ui && candidate.starts_with(ui)).then_some(candidate)
}

/// Python's `mimetypes.guess_type` for the files of a built UI.
pub fn guess_type(path: &Path) -> String {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let known = match ext.as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/vnd.microsoft.icon",
        "wasm" => "application/wasm",
        "txt" => "text/plain",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    mime_guess::from_path(path)
        .first()
        .map(|m| m.essence_str().to_string())
        .unwrap_or_else(|| "application/octet-stream".into())
}

/// A UI file. Hashed build files under `assets/` get an ETag from their size and modification
/// time; index.html, sw.js and the manifest get one from their content (deployments reset
/// modification times, so a new release of the same size must still get a new ETag).
async fn file_response(ui: &Path, path: &Path) -> std::io::Result<Response> {
    let data = tokio::fs::read(path).await?;
    let in_assets = path.starts_with(ui.join("assets"));
    let etag = if in_assets {
        let meta = tokio::fs::metadata(path).await?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .unwrap_or_default();
        let base = format!("{}-{}", modified.as_secs_f64(), meta.len());
        format!(
            "\"{}\"",
            &secrets::hex(&Sha256::digest(base.as_bytes()))[..32]
        )
    } else {
        format!("\"{}\"", &secrets::hex(&Sha256::digest(&data))[..32])
    };
    let mut response = Response::new(Body::from(data));
    let headers = response.headers_mut();
    if let Ok(value) =
        HeaderValue::from_str(&crate::routers::records::media_type(&guess_type(path)))
    {
        headers.insert(header::CONTENT_TYPE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, value);
    }
    Ok(response)
}

// --------------------------------------------------------------------------- startup

/// Opens the store, resolves the token secret and creates the first admin from the environment.
/// Must run inside the tokio runtime.
pub async fn startup() -> anyhow::Result<()> {
    let settings = crate::docstore::StoreSettings::from_env();
    crate::docstore::init(&settings)?;
    if settings.on_vercel && !settings.use_database() {
        tracing::warn!(
            "DATABASE_URL is not set: data is kept in {} and will be lost; add a Postgres database.",
            settings.data_path.display()
        );
    }
    tokio::task::spawn_blocking(crate::auth::init_token_secret)
        .await?
        .map_err(anyhow::Error::msg)?;
    crate::error::blocking(crate::auth::bootstrap_admin_from_env)
        .await
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    Ok(())
}

/// Serves the API (and the UI) on `HOST`:`PORT` (default 0.0.0.0:8000) until Ctrl-C/SIGTERM.
pub async fn serve() -> anyhow::Result<()> {
    startup().await?;
    let state = AppState::from_env();
    if let Some(ui) = &state.ui_dir {
        tracing::info!("Serving the web UI from {}", ui.display());
    }
    let host = std::env::var("HOST")
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "0.0.0.0".into());
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or(8000);
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    tracing::info!("Listening on http://{}", listener.local_addr()?);
    let app = build(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
