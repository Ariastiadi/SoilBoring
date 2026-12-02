# Server architecture (Rust)

The crate `soilboring-server` replaces the Python server in `backend/app` without changing the
HTTP API, the stored documents or the behaviour. **The Python code is the specification.**

## Layout

| Rust | Python | What |
| --- | --- | --- |
| `src/main.rs`, `src/cli.rs` | `manage.py`, uvicorn | binary `soilboring`: `serve` (default, `HOST`/`PORT`, 0.0.0.0:8000), `create-user`, `list-users`, `print-config` |
| `src/app.rs` | `main.py` | router assembly, middleware, `/api/health`, `/api/config`, the built UI, startup |
| `src/error.rs` | `HTTPException` | `AppError`, `AppResult`, `blocking()` |
| `src/validate.rs` | pydantic / FastAPI params | `JsonBody`, `QueryParams`, `Validator` (422 in FastAPI's format) |
| `src/config.rs` | `config.py` | settings read through `config::env()` (test overrides apply) |
| `src/docstore.rs` | `docstore.py` | documents in files or Postgres, `with_lock` |
| `src/py.rs`, `src/pyjson.rs` | – | Python `str()`/`repr(float)`/`strip()`/truthiness, `json.dumps` byte for byte |
| `src/auth.rs` | `auth.py`, `models.normalize_email` | accounts, hashes, tokens, throttling, TOTP, resets, `CurrentUser`/`AdminUser` extractors |
| `src/signup.rs`, `src/mailer.rs`, `src/audit.rs` | same names | account requests, SMTP, activity log |
| `src/fields.rs`, `src/entities.rs` | `fields.py`, `entities*.py` | `F`, `Entity`; definitions loaded from `data/entities.json` |
| `src/records.rs`, `src/workflow.rs` | same names | generic records engine, approval flow |
| `src/hooks.rs` | `COMPUTE_HOOKS`, `LOCK_HOOKS`, `ACTION_HOOKS` | extension points (see below) |
| `src/sheets.rs`, `src/calc/mod.rs` | `sheets.py` | worksheet catalogue (`data/sheets.json`) and the calculation registry |
| `src/calc/*`, `src/eng/*`, `src/seismic.rs` | `calc_*.py`, `cpt_calc.py`, `engineering.py`, `eng_*.py`, `seismic.py` | calculations (see `calcbase.rs`) |
| `src/geo.rs` | `geo.py` | UTM, DMS, KML (shared by records, tools and calculations) |
| `src/routers/*.rs` | `routers/*.py` | one module per Python router, `pub fn router() -> Router<AppState>` |
| `src/storage.rs`, `src/pycsv.rs` | `storage.py`, `csv` | `reports.csv` read and written exactly like Python's `csv` module; unknown columns / ambiguous IDs are 409 |
| `src/models.rs` | `models.py` | `Report`/`ReportUpdate` checks, `PydErrors` (pydantic error lists for hand-written models), `strptime` |
| `src/details.rs` | `details.py` | depth data (`details.json`, sorted keys) and photos (`photo-<id>.b64`) |
| `src/ags.rs`, `src/ags_import.rs` | `ags.py`, `ags_import.py` | AGS4 export and import (differential test: `tools/diff_ags.py` → `tests/ags_diff.rs`) |

Declarative definitions are data: `server/tools/export_defs.py` writes `data/entities.json`
(`entities.public_schema()`), `data/sheets.json` (worksheets; `calc` = Python qualified name)
and copies `data/disposable_domains.txt`. Run it after changing a Python definition; after the
cutover the JSON files are the source.

## Conventions

* **Domain code is synchronous** (like the Python modules) and runs on the blocking pool. A
  handler validates its input, then calls `error::blocking(move || ...)`. Never call
  `docstore` (or anything that uses it) directly from async code: in database mode it blocks on
  the runtime and would panic.
* **Errors**: return `AppResult<T>`. `AppError::http(status, detail)` is `HTTPException`;
  `AppError::Invalid(msg)` (422) is `records.RecordError`/`ValueError`;
  `AppError::Conflict(msg)` (409) is `ConflictError`/`WorkflowError`; `AppError::NotFound` is
  `records.NotFound` (answered `404 {"detail": "Not Found"}`); `AppError::Internal` is a 500.
  `CalcError` converts to `Invalid`. Detail texts must be the Python ones (the UI translates
  them by exact text).
* **Auth**: take `user: CurrentUser` (401/403 like `get_current_user`, including the client
  portal restriction) or `AdminUser(admin)` (`require_admin`) as the first handler argument.
  Routes whose path must be matched before the session is checked (FastAPI answers 405 first)
  use `auth::user_from_headers`/`admin_from_headers`.
* **Input**: `body: JsonBody` as the last argument, then
  `let mut v = Validator::body(body)?; let x = v.str("x", 1, 200); ... v.finish()?;`
  (`Validator::body_dict` for `Dict[str, Any] = Body(...)`; `Validator::query(&params)` for
  query parameters). Messages follow pydantic, the 422 body FastAPI's.
* **JSON**: `serde_json` with `preserve_order` (key order is what Python sends) and
  `float_roundtrip`. Records are `records::Record` (`Map<String, Value>`). A Python `float` is a
  JSON float (`json!(1.0)` writes `1.0`), an `int` an integer. Documents are written with
  `pyjson` (`pyjson::compact` for records, `Style::INDENT2` for users.json) so files stay
  byte-identical to the Python ones.
* **Locks**: `docstore::with_lock(name, || { ... })` is re-entrant; in Postgres mode it is one
  transaction (`pg_advisory_xact_lock(hashtext('soilboring_documents:<name>'))`, shared with the
  Python server). Returning `Err` rolls back: a failure that must be stored (e.g. a failed
  sign-in) is returned as a value and raised after the lock. Record changes use
  `records::lock_name(entity)`.
* **Settings**: read `config::env(...)`/`config::env_str(...)` each time (no caching), so the
  test suite can change them.
* **No state in memory** besides caches of static data: every instance (Vercel) must see the
  same data.
* Strings: Python `len()`/slicing count code points (`py::len`, `py::truncate`), `strip()`/
  `split()` use `py::strip`/`py::split_ws`, `str(x)` of a value is `py::str_of`.

## Extension points

* **Calculations**: a module `src/calc/<name>.rs` (or `src/eng/...`) exposes
  `pub fn registry() -> Vec<(&'static str, CalcFn)>` with the Python qualified names
  (`("calc_field.coordinates", coordinates)`). Register it with `pub mod <name>;` and one line in
  `calc::SOURCES`. CPT records call `"cpt_calc.interpret"` from the same registry. Unregistered
  names behave like a worksheet without calculation (it saves; the preview answers 422 "This
  worksheet has no calculation"; the catalogue says `"calc": false`). Laboratory worksheets
  marked `bounded` pass their result through `calc::lab::bound_lab` with
  `sheets::lab_results()[test]` (`sheets_lab._bounded`).
* **Record hooks** (`src/hooks.rs`): one line per hook in `COMPUTE_HOOKS`, `LOCK_HOOKS`,
  `ACTION_HOOKS` (`(entity, function)`). Several compute hooks of one entity run in list order;
  the comments there give the Python order.
* **Services** (`src/hooks.rs`): `ANALYSIS_RUNNER` and `SUMMARY_REPORT`
  (`analytics.build_summary_report`, used by `GET /api/summaries`) are `None` until the module
  that owns them is ported; set them to `Some(module::function)`. `LOAD_REPORTS`, `GET_REPORT`
  and `ALL_DETAILS` are `storage::load_reports`, `storage::get_report` and
  `details::all_details`.
* **Routes**: add `pub mod x;` in `src/routers/mod.rs` and `.merge(routers::x::router())` in
  `app::build`. `/api/audit` is served by `routers/audit.rs` (core), not by the boreholes router.
* `config::ai_server_configured()` and `auth::normalize_email()` are the shared versions of
  `ollama_client.ai_server_configured` and `models.normalize_email`.

## Tests

* Unit tests: `cargo test` (port the Python unit tests of a module next to it).
* API tests in Rust: `cargo test --test api` (`tests/api/`, harness `tests/common/mod.rs`; how to
  port a pytest file: `tests/README.md`). They replace `backend/tests` at the cutover.
* API conformance: `SOILBORING_TARGET=rust pytest backend/tests/test_x.py` starts the binary
  (`$SOILBORING_RUST_BIN`, or a `cargo build`) on a free port (`SOILBORING_TEST_PORTS=a-b` to
  choose the range) with the tests' `DATA_DIR`, secret and `SOILBORING_TESTING=1`. With
  `TEST_DATABASE_URL` both servers share that Postgres database.
* Test-only endpoints (only with `SOILBORING_TESTING=1`): `POST /api/__test__/reset`,
  `POST /api/__test__/env` (`monkeypatch.setenv` reaches the server), `GET /api/__test__/mails`
  (mails are never sent in tests; the client hands them to a patched `mailer.send`).
* Tests that need the UI use `conftest.ui_client(dist, monkeypatch)`.
