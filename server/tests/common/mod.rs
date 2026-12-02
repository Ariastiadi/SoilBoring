//! Test harness for the API tests (the Rust counterpart of `backend/tests/conftest.py`).
//!
//! Every test opens a [`TestApp`]: a fresh in-process application (the axum router, called with
//! `tower::ServiceExt::oneshot`, no network port) over the test data folder, with the same
//! environment as `conftest.py`:
//!
//! * `DATA_DIR` = a new temporary folder per test process (emptied before every test; the
//!   folders of finished runs are removed by the next run);
//! * `AUTH_TOKEN_SECRET` = `"test-secret-" + "x" * 32`, `SOILBORING_TESTING=1`;
//! * no `OLLAMA_URL`, and no `DATABASE_URL`/`POSTGRES_URL` unless `TEST_DATABASE_URL` is set,
//!   in which case the tests run in Postgres mode against that database (emptied before every
//!   test: never point it at a database you need).
//!
//! The settings, the document store and the token secret are process-wide (like the Python
//! modules), so the tests of one binary run one at a time: a `TestApp` holds a global lock until
//! it is dropped, and every new one starts from an empty store, no login throttle, no environment
//! overrides, an empty mail outbox and an empty AI cache.
//!
//! Requests are synchronous: `app.post("/api/x").json(json!({..})).headers(&h).send()`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use parking_lot::{Mutex, MutexGuard};
use serde_json::{json, Value};
use tower::ServiceExt as _;

use soilboring_server::app::{self, AppState};
use soilboring_server::{analytics, auth, config, docstore, mailer};

/// The token secret of the test suite (`conftest.py`).
pub const TEST_SECRET: &str = "test-secret-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
/// `make_user`'s default password.
pub const DEFAULT_PASSWORD: &str = "correct-horse-1";

/// Request headers, e.g. `vec![("Authorization".into(), "Bearer ...".into())]`.
pub type Headers = Vec<(String, String)>;

/// Settings that would change the behaviour if they happened to be set in the shell. They are
/// removed before the store opens (the tests set what they need with [`TestApp::setenv`]).
const CLEARED_ENV: [&str; 16] = [
    "DATABASE_URL",
    "POSTGRES_URL",
    "OLLAMA_URL",
    "ADMIN_EMAIL",
    "ADMIN_PASSWORD",
    "ALLOW_FIRST_RUN_SETUP",
    "SELF_SIGNUP",
    "ORG_NAME",
    "SMTP_HOST",
    "APP_BASE_URL",
    "VERCEL",
    "VERCEL_PROJECT_PRODUCTION_URL",
    "FRONTEND_DIST",
    "CORS_ORIGINS",
    "AUTH_TOKEN_TTL",
    "APP_TIMEZONE",
];

// --------------------------------------------------------------------------- process setup

struct Suite {
    runtime: tokio::runtime::Runtime,
    data_dir: PathBuf,
}

/// Sets the environment, opens the store and resolves the token secret, once per process.
fn suite() -> &'static Suite {
    static SUITE: OnceLock<Suite> = OnceLock::new();
    SUITE.get_or_init(|| {
        remove_stale_data_dirs();
        let data_dir = std::env::temp_dir().join(format!(
            "{DATA_DIR_PREFIX}{}-{}",
            std::process::id(),
            unique()
        ));
        std::fs::create_dir_all(&data_dir).expect("test data folder");
        // The environment is changed once, before any test thread uses the server code, and
        // only through `std::env` (which serialises its own access).
        for name in CLEARED_ENV {
            std::env::remove_var(name);
        }
        std::env::set_var("DATA_DIR", &data_dir);
        std::env::set_var("AUTH_TOKEN_SECRET", TEST_SECRET);
        std::env::set_var("SOILBORING_TESTING", "1");
        if let Ok(url) = std::env::var("TEST_DATABASE_URL") {
            if !url.trim().is_empty() {
                std::env::set_var("DATABASE_URL", url.trim());
            }
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        // The database pool keeps the runtime's handle: the store opens inside it.
        runtime
            .block_on(app::startup())
            .expect("server startup (store, token secret)");
        Suite { runtime, data_dir }
    })
}

const DATA_DIR_PREFIX: &str = "soilboring-rs-tests-";

/// Removes the data folders of earlier test processes that have ended (Linux: no `/proc/<pid>`).
fn remove_stale_data_dirs() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = name
            .strip_prefix(DATA_DIR_PREFIX)
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if cfg!(target_os = "linux") && !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn unique() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (COUNTER.fetch_add(1, Ordering::Relaxed) << 32)
}

/// One test at a time per process (parking_lot: a failed test does not poison the lock).
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock()
}

/// `clean_state` + `monkeypatch.undo()`: empty store, no throttle, no overrides, no mails.
fn reset_state() {
    docstore::reset_all_for_tests().expect("empty the document store");
    auth::reset_login_throttle().expect("reset the login throttle");
    config::clear_test_overrides();
    mailer::take_outbox();
    analytics::clear_ai_cache();
}

/// Runs a future on the suite's runtime (for tests that need async code directly).
pub fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    suite().runtime.block_on(fut)
}

/// The test data folder (file mode).
pub fn data_dir() -> &'static Path {
    &suite().data_dir
}

/// The repository root (`server/..`).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(".."))
}

// --------------------------------------------------------------------------- the app

/// The application of one test (`client` fixture plus `monkeypatch`).
pub struct TestApp {
    router: Router,
    capturing_mails: AtomicBool,
    _serial: MutexGuard<'static, ()>,
}

impl Default for TestApp {
    fn default() -> Self {
        Self::new()
    }
}

impl TestApp {
    /// A fresh app over an empty store.
    pub fn new() -> Self {
        Self::with_state(|state| state)
    }

    /// `conftest.ui_client(dist_dir, monkeypatch)`: an app that also serves the built UI from
    /// `dist` (when it has an index.html, like `FRONTEND_DIST`).
    pub fn with_ui(dist: &Path) -> Self {
        let dir = std::fs::canonicalize(dist)
            .ok()
            .filter(|d| d.join("index.html").is_file());
        Self::with_state(move |mut state| {
            state.ui_dir = dir.map(Arc::new);
            state
        })
    }

    fn with_state(adjust: impl FnOnce(AppState) -> AppState) -> Self {
        let suite = suite();
        let guard = serial();
        reset_state();
        let state = adjust(AppState {
            ui_dir: None,
            ..AppState::from_env()
        });
        let _enter = suite.runtime.enter();
        TestApp {
            router: app::build(state),
            capturing_mails: AtomicBool::new(false),
            _serial: guard,
        }
    }

    // ----------------------------------------------------------------- requests

    pub fn request(&self, method: Method, path: &str) -> RequestBuilder<'_> {
        RequestBuilder {
            app: self,
            method,
            path: path.to_string(),
            headers: Vec::new(),
            raw_headers: Vec::new(),
            query: Vec::new(),
            body: None,
        }
    }

    pub fn get(&self, path: &str) -> RequestBuilder<'_> {
        self.request(Method::GET, path)
    }

    pub fn post(&self, path: &str) -> RequestBuilder<'_> {
        self.request(Method::POST, path)
    }

    pub fn put(&self, path: &str) -> RequestBuilder<'_> {
        self.request(Method::PUT, path)
    }

    pub fn delete(&self, path: &str) -> RequestBuilder<'_> {
        self.request(Method::DELETE, path)
    }

    pub fn head(&self, path: &str) -> RequestBuilder<'_> {
        self.request(Method::HEAD, path)
    }

    fn execute(&self, mut req: RequestBuilder<'_>) -> TestResponse {
        // Like httpx/TestClient: follow redirects (301/302/303 turn a POST into a GET).
        for _ in 0..20 {
            let res = self.execute_once(&req);
            let location = res.header("location");
            let redirect = matches!(res.status, 301 | 302 | 303 | 307 | 308);
            match (redirect, location) {
                (true, Some(location)) => {
                    let target = strip_origin(&location);
                    if matches!(res.status, 301..=303) && req.method != Method::HEAD {
                        req.method = Method::GET;
                        req.body = None;
                    }
                    req.path = target;
                    req.query.clear();
                }
                _ => return res,
            }
        }
        panic!("too many redirects for {}", req.path);
    }

    fn execute_once(&self, req: &RequestBuilder<'_>) -> TestResponse {
        let mut uri = encode_path(&req.path);
        if !req.query.is_empty() {
            let query: Vec<String> = req
                .query
                .iter()
                .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
                .collect();
            uri.push(if uri.contains('?') { '&' } else { '?' });
            uri.push_str(&query.join("&"));
        }
        let mut builder = Request::builder()
            .method(req.method.clone())
            .uri(&uri)
            .header("host", "testserver");
        for (name, value) in &req.headers {
            // HTTP/1.1 header values have no surrounding whitespace.
            builder = builder.header(name.as_str(), value.trim());
        }
        for (name, value) in &req.raw_headers {
            let value = axum::http::HeaderValue::from_bytes(value)
                .unwrap_or_else(|e| panic!("bad header {name}: {e}"));
            builder = builder.header(name.as_str(), value);
        }
        let body = match &req.body {
            Some((content_type, bytes)) => {
                let has_type = req
                    .headers
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case("content-type"));
                if !has_type {
                    builder = builder.header("content-type", content_type.as_str());
                }
                builder = builder.header("content-length", bytes.len().to_string());
                Body::from(bytes.clone())
            }
            None => Body::empty(),
        };
        let mut request = builder
            .body(body)
            .unwrap_or_else(|e| panic!("bad request {uri}: {e}"));
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50000))));
        let router = self.router.clone();
        let (status, headers, body) = suite().runtime.block_on(async move {
            let response = router.oneshot(request).await.unwrap_or_else(|e| match e {});
            let (parts, body) = response.into_parts();
            let bytes = body
                .collect()
                .await
                .map(|c| c.to_bytes())
                .unwrap_or_else(|e| panic!("response body: {e}"));
            (parts.status, parts.headers, bytes)
        });
        TestResponse {
            status: status.as_u16(),
            status_code: status,
            headers,
            body: body.to_vec(),
        }
    }

    // ----------------------------------------------------------------- monkeypatch

    /// `monkeypatch.setenv(name, value)` as the server sees it (`config::env`).
    pub fn setenv(&self, name: &str, value: &str) {
        config::set_test_override(name, Some(value.to_string()));
    }

    /// `monkeypatch.delenv(name, raising=False)`.
    pub fn delenv(&self, name: &str) {
        config::set_test_override(name, None);
    }

    /// `monkeypatch.setattr(config, "ORG_NAME", value)`.
    pub fn set_org_name(&self, value: &str) {
        self.setenv("ORG_NAME", value);
    }

    /// `monkeypatch.setattr(mailer, "send", fake)`: from now on [`TestApp::mails`] returns the
    /// mails the server "sent" (the server only sends when `SMTP_HOST` and a base URL are set;
    /// in the test suite nothing leaves the process).
    pub fn capture_mails(&self) {
        mailer::take_outbox();
        self.capturing_mails.store(true, Ordering::Relaxed);
    }

    /// The mails sent since [`TestApp::capture_mails`] or the last call.
    pub fn mails(&self) -> Vec<Mail> {
        assert!(
            self.capturing_mails.load(Ordering::Relaxed),
            "call capture_mails() first"
        );
        mailer::take_outbox()
            .into_iter()
            .map(|m| Mail {
                to: str_of(&m["to"]),
                subject: str_of(&m["subject"]),
                body: str_of(&m["body"]),
            })
            .collect()
    }

    // ----------------------------------------------------------------- accounts

    /// `make_user(email, password, role)`: creates the account through the server's own code.
    pub fn make_user(&self, email: &str, password: &str, role: &str) -> (String, String) {
        auth::create_user(email, password, role)
            .unwrap_or_else(|e| panic!("create_user({email}): {}", e.detail_text()));
        (email.to_string(), password.to_string())
    }

    /// `make_user(email)` with the default password and role ("general").
    pub fn make_general(&self, email: &str) -> (String, String) {
        self.make_user(email, DEFAULT_PASSWORD, "general")
    }

    /// `login_headers(client, email, password)`: signs in (must answer 200).
    pub fn login_headers(&self, email: &str, password: &str) -> Headers {
        let res = self
            .post("/api/auth/login")
            .json(json!({"email": email, "password": password}))
            .send();
        assert_eq!(res.status, 200, "login {email}: {}", res.text());
        bearer(res.json()["token"].as_str().unwrap_or_default())
    }

    /// The `admin_headers` fixture: admin@example.com (created if missing), signed in.
    pub fn admin_headers(&self) -> Headers {
        self.ensure_user("admin@example.com", "admin");
        self.login_headers("admin@example.com", DEFAULT_PASSWORD)
    }

    /// The `general_headers` fixture: worker@example.com, signed in (the fixture depends on
    /// `admin_headers`, so the admin account exists too).
    pub fn general_headers(&self) -> Headers {
        self.ensure_user("admin@example.com", "admin");
        self.ensure_user("worker@example.com", "general");
        self.login_headers("worker@example.com", DEFAULT_PASSWORD)
    }

    fn ensure_user(&self, email: &str, role: &str) {
        if !auth::user_exists(email).unwrap_or(false) {
            self.make_user(email, DEFAULT_PASSWORD, role);
        }
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        // monkeypatch.undo(): the next test starts without overrides or mails.
        config::clear_test_overrides();
        mailer::take_outbox();
    }
}

/// `{"Authorization": f"Bearer {token}"}`.
pub fn bearer(token: &str) -> Headers {
    vec![("Authorization".to_string(), format!("Bearer {token}"))]
}

/// One mail the server "sent".
#[derive(Debug, Clone)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub body: String,
}

// --------------------------------------------------------------------------- requests

pub struct RequestBuilder<'a> {
    app: &'a TestApp,
    method: Method,
    path: String,
    headers: Headers,
    raw_headers: Vec<(String, Vec<u8>)>,
    query: Vec<(String, String)>,
    body: Option<(String, Vec<u8>)>,
}

impl RequestBuilder<'_> {
    /// `json=...`
    pub fn json(mut self, body: Value) -> Self {
        let text = serde_json::to_vec(&body).unwrap_or_default();
        self.body = Some(("application/json".into(), text));
        self
    }

    /// `content=...` with a content type (e.g. raw JSON text with NaN).
    pub fn body(mut self, content_type: &str, bytes: impl Into<Vec<u8>>) -> Self {
        self.body = Some((content_type.to_string(), bytes.into()));
        self
    }

    /// `files=...`/`data=...`: a multipart/form-data body. `files` are
    /// `(field, file name, content type, bytes)`.
    pub fn multipart(
        mut self,
        fields: &[(&str, &str)],
        files: &[(&str, &str, &str, &[u8])],
    ) -> Self {
        let boundary = format!("soilboring-test-{:016x}", unique());
        let mut out = Vec::new();
        for (name, value) in fields {
            out.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .as_bytes(),
            );
        }
        for (name, filename, content_type, bytes) in files {
            out.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
                )
                .as_bytes(),
            );
            out.extend_from_slice(bytes);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        self.body = Some((format!("multipart/form-data; boundary={boundary}"), out));
        self
    }

    /// `params=...`
    pub fn query(mut self, params: &[(&str, &str)]) -> Self {
        self.query
            .extend(params.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        self
    }

    /// `headers=...` (a fixture's headers).
    pub fn headers(mut self, headers: &Headers) -> Self {
        self.headers.extend(headers.iter().cloned());
        self
    }

    /// One more header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// One more header given as bytes (e.g. Latin-1 text: `"x\xe9".encode("latin-1")`).
    pub fn header_bytes(mut self, name: &str, value: &[u8]) -> Self {
        self.raw_headers.push((name.to_string(), value.to_vec()));
        self
    }

    pub fn send(self) -> TestResponse {
        let app = self.app;
        app.execute(self)
    }
}

/// Percent-encodes what httpx would in a path (spaces, quotes, non-ASCII, ...), keeping `%`
/// escapes, `?query` and the reserved characters as given.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:@/?%[]".contains(ch) {
            out.push(ch);
        } else if ch == '#' {
            break;
        } else {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn strip_origin(location: &str) -> String {
    for scheme in ["http://", "https://"] {
        if let Some(rest) = location.strip_prefix(scheme) {
            return match rest.find('/') {
                Some(i) => rest[i..].to_string(),
                None => "/".to_string(),
            };
        }
    }
    location.to_string()
}

/// A response: `status`, headers, body.
#[derive(Debug, Clone)]
pub struct TestResponse {
    /// `status_code`
    pub status: u16,
    pub status_code: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl TestResponse {
    /// `res.json()` (panics with the body when it is not JSON).
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "response {} is not JSON ({e}): {}",
                self.status,
                self.text()
            )
        })
    }

    /// `res.text`
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// `res.content`
    pub fn content(&self) -> &[u8] {
        &self.body
    }

    /// `res.headers.get(name)` (case-insensitive; several values joined with ", " like httpx).
    pub fn header(&self, name: &str) -> Option<String> {
        let values: Vec<String> = self
            .headers
            .get_all(name)
            .iter()
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .collect();
        (!values.is_empty()).then(|| values.join(", "))
    }

    /// `res.headers[name]` (panics when missing).
    pub fn h(&self, name: &str) -> String {
        self.header(name)
            .unwrap_or_else(|| panic!("no {name} header in {:?}", self.headers))
    }

    /// `res.json()["detail"]` as text.
    pub fn detail(&self) -> String {
        str_of(&self.json()["detail"])
    }
}

// --------------------------------------------------------------------------- fixtures and values

/// `sample_report(**overrides)`.
pub fn sample_report(overrides: Value) -> Value {
    let mut data = json!({
        "BoreholeID": "BH-001",
        "ProjectName": "Proyek Jalan Layang",
        "SiteName": "Zona A",
        "Latitude": "-6.176",
        "Longitude": "106.865",
        "StartDate": "2026-03-10",
        "EndDate": "2026-03-11",
        "DrillingMethod": "Wash Boring + SPT",
        "FinalDepth_m": "30.0",
        "TargetDepth_m": "30",
        "GroundwaterEncountered": true,
        "GroundwaterDepth_m": "2.8",
        "USCS_Class": "CL",
        "Avg_SPT_N60": "14",
        "Contractor": "PT GeoBore",
        "Remarks": "Lapisan lempung, lunak",
    });
    merge(&mut data, overrides);
    data
}

/// `{**base, **extra}` for JSON objects (in place).
pub fn merge(base: &mut Value, extra: Value) {
    if let (Value::Object(base), Value::Object(extra)) = (base, extra) {
        for (k, v) in extra {
            base.insert(k, v);
        }
    }
}

/// `{**base, **extra}` as a new value.
pub fn merged(base: &Value, extra: Value) -> Value {
    let mut out = base.clone();
    merge(&mut out, extra);
    out
}

/// A JSON string's text, other values as JSON.
pub fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A JSON number as f64 (panics otherwise): for `==` against Python numbers.
pub fn num(v: &Value) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("expected a number, got {v}"))
}

/// Python's `==` on JSON values: numbers compare by value (`1 == 1.0`), objects ignore key order.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => i == j,
            _ => x.as_f64() == y.as_f64(),
        },
        (Value::Bool(x), Value::Number(y)) | (Value::Number(y), Value::Bool(x)) => {
            y.as_f64() == Some(if *x { 1.0 } else { 0.0 })
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => a == b,
    }
}

/// `assert a == b` with Python's equality (see [`py_eq`]). The test binary declares
/// `#[macro_use] mod common;` first, so every test module can use it.
macro_rules! assert_py_eq {
    ($left:expr, $right:expr $(,)?) => {{
        let (l, r): (serde_json::Value, serde_json::Value) = ($left.clone().into(), $right.clone().into());
        assert!($crate::common::py_eq(&l, &r), "assert_py_eq failed\n  left: {l}\n right: {r}");
    }};
    ($left:expr, $right:expr, $($msg:tt)+) => {{
        let (l, r): (serde_json::Value, serde_json::Value) = ($left.clone().into(), $right.clone().into());
        assert!($crate::common::py_eq(&l, &r), "assert_py_eq failed: {}\n  left: {l}\n right: {r}", format!($($msg)+));
    }};
}

/// The `[x[key] for x in items]` list of a JSON array, as text.
pub fn pluck(items: &Value, key: &str) -> Vec<String> {
    items
        .as_array()
        .map(|a| a.iter().map(|x| str_of(&x[key])).collect())
        .unwrap_or_default()
}

/// `tmp_path`: a fresh folder (inside a fresh parent, so `tmp_path.parent` is private too),
/// removed when dropped.
pub struct TempDir {
    root: PathBuf,
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "soilboring-tmp-{}-{:x}",
            std::process::id(),
            unique()
        ));
        let path = root.join("tmp");
        std::fs::create_dir_all(&path).expect("temporary folder");
        TempDir { root, path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `tmp_path.parent`
    pub fn parent(&self) -> &Path {
        &self.root
    }
}

impl Default for TempDir {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// --------------------------------------------------------------------------- fake AI server

/// A local stand-in for the Ollama chat endpoint (`fake_ai_server(reply)` in the AI tests):
/// answers every POST with `reply` and records `{"json": body, "auth": Authorization}`.
/// Point the server at it with `app.setenv("OLLAMA_URL", &fake.url)`.
pub struct FakeAiServer {
    pub url: String,
    received: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeAiServer {
    pub fn start(reply: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("fake AI server port");
        let addr = listener.local_addr().expect("fake AI server address");
        let received = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (got, stopping) = (received.clone(), stop.clone());
        let answer = serde_json::to_vec(&reply).unwrap_or_default();
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(stream) = stream {
                    let _ = serve_one(stream, &answer, &got);
                }
            }
        });
        FakeAiServer {
            url: format!("http://{addr}/api/chat"),
            received,
            stop,
            addr,
            thread: Some(thread),
        }
    }

    /// The requests received so far.
    pub fn received(&self) -> Vec<Value> {
        self.received.lock().clone()
    }
}

fn serve_one(stream: TcpStream, answer: &[u8], got: &Mutex<Vec<Value>>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let (mut length, mut authorization) = (0usize, Value::Null);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_string());
            if name == "content-length" {
                length = value.parse().unwrap_or(0);
            } else if name == "authorization" {
                authorization = Value::String(value);
            }
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let parsed = serde_json::from_slice(&body).unwrap_or(Value::Null);
    got.lock()
        .push(json!({"json": parsed, "auth": authorization}));
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        answer.len()
    )?;
    stream.write_all(answer)?;
    stream.flush()
}

impl Drop for FakeAiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
