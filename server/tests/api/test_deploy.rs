//! Port of `backend/tests/test_deploy.py`: single-service deployment, the API also serves the
//! built UI (root Dockerfile).
//!
//! `test_vercel_dependency_list_matches_requirements` is not ported: it compares the Python
//! dependency lists (`pyproject.toml`, `backend/requirements.txt`), which go away with the Python
//! server.

use std::fs;
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use crate::common::*;

fn set_mtime(path: &std::path::Path, secs: u64) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn test_public_config_exposes_only_org_name() {
    let app = TestApp::new();
    app.set_org_name("PT Contoh Geoteknik");
    assert_eq!(
        app.get("/api/config").send().json(),
        json!({"org_name": "PT Contoh Geoteknik", "app_name": "Soil Boring Ops", "ai_server": false, "email_reset": false, "signup": true})
    );
}

#[test]
fn test_serves_built_ui_with_spa_fallback() {
    let tmp = TempDir::new();
    let tmp_path = tmp.path();
    fs::create_dir(tmp_path.join("assets")).unwrap();
    fs::write(
        tmp_path.join("index.html"),
        "<!doctype html><title>ui</title>",
    )
    .unwrap();
    fs::write(tmp_path.join("assets").join("app.js"), "console.log(1)").unwrap();
    fs::write(tmp.parent().join("secret.txt"), "nope").unwrap();
    let c = TestApp::with_ui(tmp_path);
    let page = c.get("/").send();
    assert!(page.status == 200 && page.text().contains("<title>ui</title>"));
    let csp = page.h("content-security-policy");
    assert!(csp.contains("frame-ancestors 'none'"));
    // On-device AI: WebAssembly, blob workers, model from Hugging Face, engine from jsDelivr.
    assert!(csp.contains("'wasm-unsafe-eval'") && csp.contains("worker-src 'self' blob:"));
    assert!(csp.contains("https://huggingface.co") && csp.contains("https://cdn.jsdelivr.net"));
    assert_eq!(page.h("cross-origin-opener-policy"), "same-origin");
    assert_eq!(page.h("cross-origin-embedder-policy"), "require-corp");
    let asset = c.get("/assets/app.js").send();
    assert!(asset.status == 200 && asset.h("cache-control").contains("immutable"));
    assert_eq!(c.get("/some/client/route").send().text(), page.text());
    assert_eq!(c.get("/../secret.txt").send().text(), page.text()); // no escape from the UI folder
    assert_eq!(c.get("/api/health").send().json(), json!({"status": "ok"}));
    assert_eq!(c.get("/api/unknown").send().status, 404);
    assert_eq!(c.get("/api/reports").send().status, 401);
    assert_eq!(c.get("/assets/missing.js").send().status, 404);
    assert_eq!(c.get("/%00").send().status, 200);
    assert_eq!(c.get(&format!("/{}", "a".repeat(300))).send().status, 200);
    assert!(c
        .get("/docs")
        .send()
        .header("content-security-policy")
        .is_none());
}

#[test]
fn test_head_request_on_ui() {
    let tmp = TempDir::new();
    fs::write(tmp.path().join("index.html"), "<!doctype html>").unwrap();
    let c = TestApp::with_ui(tmp.path());
    assert_eq!(c.head("/").send().status, 200);
}

/// On Vercel the UI comes from frontend/dist and files may only be written under /tmp.
#[test]
fn test_vercel_defaults() {
    let root = repo_root();
    let config: Value =
        serde_json::from_str(&fs::read_to_string(root.join("vercel.json")).unwrap()).unwrap();
    // The API is the Rust function; Vercel serves the built UI as static files.
    assert!(config["functions"].get("api/index.rs").is_some());
    assert_eq!(config["outputDirectory"], "frontend/dist");
    assert!(config["framework"].is_null());
    let rewrites = config["rewrites"].as_array().unwrap();
    assert!(rewrites
        .iter()
        .any(|r| r["source"] == "/api/:path*" && r["destination"] == "/api/index"));
    let ignore = fs::read_to_string(root.join(".vercelignore")).unwrap();
    assert!(!ignore.lines().any(|l| l.trim() == "frontend/dist/**"));

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_soilboring"))
        .arg("print-config")
        .env_remove("DATA_DIR")
        .env_remove("FRONTEND_DIST")
        .env_remove("DATABASE_URL")
        .env_remove("POSTGRES_URL")
        .env("VERCEL", "1")
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let settings: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(settings["on_vercel"] == true && settings["data_dir"] == "/tmp/soilboring-data");
    let dist = fs::canonicalize(root.join("frontend").join("dist")).unwrap_or_else(|_| {
        fs::canonicalize(&root)
            .unwrap()
            .join("frontend")
            .join("dist")
    });
    assert_eq!(settings["frontend_dist"], dist.display().to_string());
}

/// A new release of index.html with the same size and mtime must get a new ETag.
#[test]
fn test_app_shell_etag_follows_content() {
    let tmp = TempDir::new();
    let index = tmp.path().join("index.html");
    fs::write(&index, "<script src=/assets/index-AAAA.js></script>").unwrap();
    set_mtime(&index, 315532800);
    let c = TestApp::with_ui(tmp.path());
    let first = c.get("/").send().h("etag");
    fs::write(&index, "<script src=/assets/index-BBBB.js></script>").unwrap();
    set_mtime(&index, 315532800);
    let second = c.get("/").send();
    assert!(second.h("etag") != first && second.text().contains("BBBB"));
    assert_eq!(second.h("cache-control"), "no-cache");
    assert_eq!(c.get("/sw.js").send().h("etag"), second.h("etag")); // SPA fallback
}
