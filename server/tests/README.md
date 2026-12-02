# Server tests

| Where | What |
| --- | --- |
| `src/**` `#[cfg(test)]` | unit tests next to the code |
| `tests/*.rs` (`calc_*`, `*_diff`, ...) | calculation tests and differential tests against recorded reference results (`tests/fixtures/*.json`) |
| `tests/api/` | the API tests, one module per area, one test binary |
| `tests/common/mod.rs` | the API test harness |

The fixtures under `tests/fixtures/` are fixed reference data (results recorded from the earlier
Python server, which the Rust server replaced without changing the API). Change a fixture only
together with an intended change of behaviour, and say so in the commit.

## Running

```bash
cargo test -p soilboring-server                      # everything
cargo test -p soilboring-server --test api           # API tests only
cargo test -p soilboring-server --test api test_auth # one module (name filter)
TEST_DATABASE_URL=postgres://user@127.0.0.1:5432/scratch cargo test -p soilboring-server --test api
```

Without `TEST_DATABASE_URL` the documents live in a temporary folder (file mode). With it the
tests run in Postgres mode and **empty that database before every test**: use a scratch database
only. `DATABASE_URL`/`POSTGRES_URL` from the shell are always ignored.

Each `TestApp::new()` takes a process-wide lock, so the API tests run one at a time (the store,
settings and token secret are process-wide, as in the server). Every test starts with an empty
store, no login throttle, no environment overrides, no mails and an empty AI cache.

## Writing an API test

1. Add the test to the module of its area in `tests/api/` (or create `tests/api/test_<area>.rs`
   and add `mod test_<area>;` to `tests/api/main.rs`).
2. Start the module with `use crate::common::*;`. Each test begins with
   `let app = TestApp::new();`.
3. Server internals the test needs are the crate's functions (`soilboring_server::auth`,
   `docstore`, `audit`, `signup`, ...). They are synchronous and may be called from the test.
4. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and the test.

| Need | Harness |
| --- | --- |
| a test | `#[test] fn test_x() { let app = TestApp::new(); ... }` |
| admin / field user headers | `let admin_headers = app.admin_headers();` / `app.general_headers()` (also creates the admin) |
| another account | `app.make_general(email)` / `app.make_user(email, DEFAULT_PASSWORD, "lab")` (returns `(email, password)`) |
| sign in | `app.login_headers(email, pw)`; a raw token: `bearer(&t)` |
| a JSON request | `app.post(url).json(json!(body)).headers(&h).send()` |
| query string / raw body | `.query(&[("k", "v")])` / `.body("application/json", text)` |
| a header that is not valid UTF-8 | `.header_bytes("Authorization", b"...\xe9")` |
| a file upload | `.multipart(&[("field", "value")], &[("file", "a.ags", "text/plain", bytes)])` |
| the response | `res.status`, `res.json()`, `res.text()`, `res.content()`, `res.detail()` |
| a response header | `res.h("etag")` (must exist) / `res.header("etag")` (optional) |
| merge two objects | `merged(&a, json!({"x": 1}))` |
| one field of every item | `pluck(&items, "email")` |
| numbers by value (`55` equals `55.0`) | `assert_py_eq!(a, json!(...))` or `num(&v) == 55.0` |
| a borehole log body | `sample_report(json!({"BoreholeID": "BH-A"}))` |
| an environment variable | `app.setenv(n, v)` / `app.delenv(n)` (undone when `app` drops) |
| the organisation name | `app.set_org_name(v)` |
| mails the server sent | `app.capture_mails();` ... `app.mails()` (`Mail { to, subject, body }`) |
| the server serving a built UI | `TestApp::with_ui(dir)` |
| a temporary folder | `let tmp = TempDir::new(); tmp.path(); tmp.parent()` |
| an AI server | `let ai = FakeAiServer::start(json!(reply)); app.setenv("OLLAMA_URL", &ai.url); ai.received()` |
| an `HTTPException` from a function | `match f() { Err(AppError::Http { status, detail, .. }) => ..., other => panic!(...) }` |
| the `soilboring` binary | `Command::new(env!("CARGO_BIN_EXE_soilboring"))` |

Settings are overridden through `config::env`, so the server code must read them with
`config::env`/`config::env_str`, not `std::env::var`. To fake an outside service, drive the real
code against a fake server (e.g. `FakeAiServer`).

## Conventions

* No network port: requests go to the router in process (`tower::ServiceExt::oneshot`), from
  `127.0.0.1`, following redirects. Header values are trimmed.
* No `sleep`s and no dependence on test order; a test leaves nothing behind (`TestApp` resets on
  creation and on drop, `TempDir` removes itself).
* These tests are the API contract (paths, JSON shapes, status codes and the exact `detail`
  texts the UI translates): change an expectation only together with an intended API change.
* A test that only checks a pure calculation belongs next to the Rust module as a unit test.
