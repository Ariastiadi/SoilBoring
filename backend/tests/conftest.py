import contextlib
import importlib
import os
import pathlib
import socket
import subprocess
import tempfile
import time

# Must be set before the app modules are imported (they read it at import time).
_TMP = tempfile.mkdtemp(prefix="soilboring-tests-")
os.environ["DATA_DIR"] = _TMP
os.environ["AUTH_TOKEN_SECRET"] = "test-secret-" + "x" * 32
os.environ.pop("OLLAMA_URL", None)
# The tests empty the whole store between runs, so they never use a database URL that
# happens to be set in the shell (it could be production). Use TEST_DATABASE_URL instead.
for _name in ("DATABASE_URL", "POSTGRES_URL"):
    os.environ.pop(_name, None)
if os.environ.get("TEST_DATABASE_URL"):
    os.environ["DATABASE_URL"] = os.environ["TEST_DATABASE_URL"]
os.environ["SOILBORING_TESTING"] = "1"

import httpx
import pytest
from fastapi.testclient import TestClient

from backend.app import analytics, auth, config, docstore, mailer
from backend.app.main import app

# --------------------------------------------------------------------------- #
# Conformance mode: SOILBORING_TARGET=rust runs the same tests against the Rust server
# (server/). The Python modules stay importable: tests that call them directly (e.g.
# auth.create_user) share the data folder or database with the Rust server.
#
#   SOILBORING_RUST_BIN   a built `soilboring` binary (default: `cargo build` it)
#   SOILBORING_TEST_PORTS port range for the servers, e.g. "18100-18199" (default: any free)
# --------------------------------------------------------------------------- #

TARGET = os.environ.get("SOILBORING_TARGET", "python").strip().lower()
RUST = TARGET == "rust"
ROOT = pathlib.Path(__file__).resolve().parents[2]
_ORIGINAL_SEND = mailer.send


def _free_port() -> int:
    span = os.environ.get("SOILBORING_TEST_PORTS", "").strip()
    if span:
        low, high = (int(p) for p in span.split("-", 1))
        for port in range(low, high + 1):
            with socket.socket() as s:
                try:
                    s.bind(("127.0.0.1", port))
                except OSError:
                    continue
                return port
        raise RuntimeError(f"No free port in {span}")
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


_BINARY = None


def rust_binary() -> str:
    """The `soilboring` binary: $SOILBORING_RUST_BIN, or a debug build made once per session."""
    global _BINARY
    if _BINARY is None:
        given = os.environ.get("SOILBORING_RUST_BIN", "").strip()
        if given:
            _BINARY = given
        else:
            subprocess.run(["cargo", "build", "--quiet", "--bin", "soilboring"], cwd=ROOT, check=True)
            target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
            _BINARY = str(target / "debug" / "soilboring")
    return _BINARY


class RustServer:
    """One Rust server process on a free local port."""

    def __init__(self, extra_env=None):
        self.port = _free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        env = dict(os.environ)
        for name in ("FRONTEND_DIST", "VERCEL"):
            env.pop(name, None)
        env.update({"HOST": "127.0.0.1", "PORT": str(self.port)})
        env.update(extra_env or {})
        self.process = subprocess.Popen([rust_binary(), "serve"], env=env, cwd=ROOT)
        deadline = time.time() + 120
        while True:
            if self.process.poll() is not None:
                raise RuntimeError(f"The Rust server stopped with exit code {self.process.returncode}")
            try:
                if httpx.get(self.url + "/api/health", timeout=1).status_code == 200:
                    break
            except httpx.HTTPError:
                pass
            if time.time() > deadline:
                self.stop()
                raise RuntimeError("The Rust server did not answer /api/health")
            time.sleep(0.1)

    def stop(self):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()


class RustClient(httpx.Client):
    """httpx client with the TestClient interface used by the tests. After each request the
    mails the server "sent" are handed to ``mailer.send`` when a test replaced it."""

    def __init__(self, base_url):
        super().__init__(base_url=base_url, follow_redirects=True, timeout=120)

    def request(self, *args, **kwargs):
        headers = kwargs.get("headers")
        if headers:
            # HTTP/1.1 header values have no surrounding whitespace (TestClient sends them as
            # given; the server strips them the same way).
            kwargs["headers"] = {k: v.strip() if isinstance(v, str) else v for k, v in dict(headers).items()}
        response = super().request(*args, **kwargs)
        if mailer.send is not _ORIGINAL_SEND:
            for mail in super().request("GET", "/api/__test__/mails").json():
                mailer.send(mail["to"], mail["subject"], mail["body"])
        return response


_SERVER = None


def rust_server() -> RustServer:
    global _SERVER
    if _SERVER is None:
        _SERVER = RustServer()
    return _SERVER


def _server_env(values):
    """Environment changes of a test, also applied to the running Rust server."""
    if RUST and _SERVER is not None:
        httpx.post(_SERVER.url + "/api/__test__/env", json=values, timeout=10).raise_for_status()


class ServerAwareMonkeyPatch(pytest.MonkeyPatch):
    """In Rust mode, environment changes (and ``config.ORG_NAME``) reach the Rust server too."""

    def setenv(self, name, value, prepend=None):
        super().setenv(name, value, prepend)
        _server_env({name: os.environ.get(name)})

    def delenv(self, name, raising=True):
        super().delenv(name, raising)
        _server_env({name: None})

    def setattr(self, target, name, value=pytest.MonkeyPatch.__init__, raising=True):  # noqa: A003
        if value is pytest.MonkeyPatch.__init__:
            super().setattr(target, name, raising=raising)
            return
        super().setattr(target, name, value, raising=raising)
        if target is config and name == "ORG_NAME":
            _server_env({"ORG_NAME": value})

    def undo(self):
        super().undo()
        if RUST and _SERVER is not None:
            httpx.post(_SERVER.url + "/api/__test__/reset", timeout=10)


@pytest.fixture
def monkeypatch():
    patcher = ServerAwareMonkeyPatch() if RUST else pytest.MonkeyPatch()
    yield patcher
    patcher.undo()


@pytest.fixture(scope="session", autouse=True)
def _rust_session():
    if RUST:
        rust_server()
    yield
    if _SERVER is not None:
        _SERVER.stop()


@pytest.fixture(autouse=True)
def clean_state():
    docstore.reset_all_for_tests()
    auth.reset_login_throttle()
    analytics.clear_ai_cache()
    if RUST:
        httpx.post(rust_server().url + "/api/__test__/reset", timeout=10).raise_for_status()
    yield


@pytest.fixture
def client():
    if RUST:
        with RustClient(rust_server().url) as test_client:
            yield test_client
        return
    with TestClient(app) as test_client:
        yield test_client


@contextlib.contextmanager
def ui_client(dist_dir, monkeypatch):
    """A client of an app that also serves the built UI from ``dist_dir`` (root Dockerfile)."""
    if RUST:
        server = RustServer({"FRONTEND_DIST": str(dist_dir)})
        try:
            with RustClient(server.url) as c:
                yield c
        finally:
            server.stop()
        return
    monkeypatch.setenv("FRONTEND_DIST", str(dist_dir))
    from backend.app import main

    module = importlib.reload(main)
    try:
        with TestClient(module.app) as c:
            yield c
    finally:
        monkeypatch.delenv("FRONTEND_DIST")
        importlib.reload(main)


def make_user(email, password="correct-horse-1", role="general"):
    auth.create_user(email, password, role)
    return email, password


@pytest.fixture
def admin_headers(client):
    email, password = make_user("admin@example.com", role="admin")
    return login_headers(client, email, password)


@pytest.fixture
def general_headers(client, admin_headers):
    email, password = make_user("worker@example.com", role="general")
    return login_headers(client, email, password)


def login_headers(client, email, password):
    res = client.post("/api/auth/login", json={"email": email, "password": password})
    assert res.status_code == 200, res.text
    return {"Authorization": f"Bearer {res.json()['token']}"}


def sample_report(**overrides):
    data = {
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
        "GroundwaterEncountered": True,
        "GroundwaterDepth_m": "2.8",
        "USCS_Class": "CL",
        "Avg_SPT_N60": "14",
        "Contractor": "PT GeoBore",
        "Remarks": "Lapisan lempung, lunak",
    }
    data.update(overrides)
    return data
