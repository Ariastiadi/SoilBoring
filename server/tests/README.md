# Server tests

| Where | What |
| --- | --- |
| `src/**` `#[cfg(test)]` | unit tests next to the code |
| `tests/*.rs` (`calc_*`, `*_diff`, ...) | calculation fixtures and differential tests against recorded Python results |
| `tests/api/` | the API tests (formerly `backend/tests/test_*.py`), one module per pytest file, one test binary |
| `tests/common/mod.rs` | the API test harness (formerly `conftest.py`) |

## Running

```bash
cargo test -p soilboring-server                      # everything
cargo test -p soilboring-server --test api           # API tests only
cargo test -p soilboring-server --test api test_auth # one file (module name filter)
TEST_DATABASE_URL=postgres://user@127.0.0.1:5432/scratch cargo test -p soilboring-server --test api
```

Without `TEST_DATABASE_URL` the documents live in a temporary folder. With it the tests run in
Postgres mode and **empty that database before every test**: use a scratch database only.
`DATABASE_URL`/`POSTGRES_URL` from the shell are always ignored.

Each `TestApp::new()` takes a process-wide lock, so the API tests run one at a time (the store,
settings and token secret are process-wide, as in the server). Every test starts with an empty
store, no login throttle, no environment overrides, no mails and an empty AI cache.

## Porting a pytest file

1. Create `tests/api/test_<name>.rs` (same name as the Python file) and add `mod test_<name>;`
   to `tests/api/main.rs`.
2. Start it with `use crate::common::*;` and port every test with the **same name**, the same
   requests and the same assertions. Each test begins with `let app = TestApp::new();`.
3. Python internals the test calls become the crate's functions (`soilboring_server::auth`,
   `docstore`, `audit`, `signup`, ...). They are synchronous and may be called from the test.
4. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and the test.

| pytest | Rust |
| --- | --- |
| `def test_x(client):` | `#[test] fn test_x() { let app = TestApp::new(); ... }` |
| `admin_headers` / `general_headers` fixture | `let admin_headers = app.admin_headers();` / `app.general_headers()` (also creates the admin, like the fixture) |
| `make_user(email)` / `make_user(email, role="lab")` | `app.make_general(email)` / `app.make_user(email, DEFAULT_PASSWORD, "lab")` (returns `(email, password)`) |
| `login_headers(client, email, pw)` | `app.login_headers(email, pw)` |
| `{"Authorization": f"Bearer {t}"}` | `bearer(&t)` |
| `client.post(url, json=body, headers=h)` | `app.post(url).json(json!(body)).headers(&h).send()` |
| `params={...}` / `content=..., headers={"Content-Type": ...}` | `.query(&[("k", "v")])` / `.body("application/json", text)` |
| `headers={"Authorization": b"...\xe9"}` (bytes) | `.header_bytes("Authorization", b"...\xe9")` |
| `files={...}, data={...}` | `.multipart(&[("field", "value")], &[("file", "a.ags", "text/plain", bytes)])` |
| `res.status_code`, `res.json()`, `res.text`, `res.content` | `res.status`, `res.json()`, `res.text()`, `res.content()` |
| `res.headers["etag"]` / `.get(...)` | `res.h("etag")` / `res.header("etag")` |
| `res.json()["detail"]` | `res.detail()` |
| `{**a, "x": 1}` | `merged(&a, json!({"x": 1}))` |
| `[u["email"] for u in items]` | `pluck(&items, "email")` |
| `a == b` with ints vs floats (`55 == 55.0`) | `assert_py_eq!(a, json!(...))` or `num(&v) == 55.0` |
| `sample_report(BoreholeID="BH-A")` | `sample_report(json!({"BoreholeID": "BH-A"}))` |
| `monkeypatch.setenv(n, v)` / `delenv(n)` | `app.setenv(n, v)` / `app.delenv(n)` (undone when `app` drops) |
| `monkeypatch.setattr(config, "ORG_NAME", v)` | `app.set_org_name(v)` |
| `monkeypatch.setattr(mailer, "send", fake)` | `app.capture_mails();` ... `app.mails()` (`Mail { to, subject, body }`) |
| `ui_client(tmp_path, monkeypatch)` | `TestApp::with_ui(dir)` |
| `tmp_path`, `tmp_path.parent` | `let tmp = TempDir::new(); tmp.path(); tmp.parent()` |
| `fake_ai_server(reply)` | `let ai = FakeAiServer::start(json!(reply)); app.setenv("OLLAMA_URL", &ai.url); ai.received()` |
| `pytest.raises(HTTPException)` | `match f() { Err(AppError::Http { status, detail, .. }) => ..., other => panic!(...) }` |
| `subprocess.run([rust_binary(), ...])` | `Command::new(env!("CARGO_BIN_EXE_soilboring"))` |

Settings are overridden through `config::env` (the same mechanism as `/api/__test__/env`), so
the server code must read them with `config::env`/`config::env_str`, not `std::env::var`.
Patching a Python function to fake its result (e.g. `analytics.ask_strict`) has no direct
equivalent: drive the real code instead (e.g. with `FakeAiServer`).

## Conventions

* No network port: requests go to the router in process (`tower::ServiceExt::oneshot`), from
  `127.0.0.1`, following redirects like httpx. Header values are trimmed.
* No `sleep`s and no dependence on test order; a test leaves nothing behind (`TestApp` resets on
  creation and on drop, `TempDir` removes itself).
* Keep the Python test's comments and its order of requests: these tests are the API contract.
* A test that only checks Python internals (pure calculations) belongs next to the Rust module
  as a unit test, not here.
