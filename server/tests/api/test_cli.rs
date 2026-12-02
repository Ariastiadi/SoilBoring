//! The `soilboring` subcommands that are not the server itself: `seed-demo` and `healthcheck`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};

use crate::common::*;

fn soilboring(args: &[&str], data_dir: &std::path::Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_soilboring"))
        .args(args)
        .env_remove("DATABASE_URL")
        .env_remove("POSTGRES_URL")
        .env_remove("VERCEL")
        .env("DATA_DIR", data_dir)
        .output()
        .expect("run soilboring")
}

#[test]
fn test_seed_demo_writes_logs_and_keeps_existing_ones() {
    let tmp = TempDir::new();
    let csv = tmp.path().join("reports.csv");

    let out = soilboring(&["seed-demo", "-n", "40", "--seed", "7"], tmp.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("Wrote 40 synthetic logs to "));
    let first = std::fs::read_to_string(&csv).unwrap();
    assert_eq!(first.lines().count(), 41);
    assert!(first.starts_with("BoreholeID,ProjectName,SiteName,"));

    // Existing logs are never overwritten without --force.
    let out = soilboring(&["seed-demo"], tmp.path());
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("use --force to overwrite"));
    assert_eq!(std::fs::read_to_string(&csv).unwrap(), first);

    // The same seed gives the same logs.
    let out = soilboring(
        &["seed-demo", "--force", "--count=40", "--seed=7"],
        tmp.path(),
    );
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&csv).unwrap(), first);

    let out = soilboring(&["seed-demo", "--force"], tmp.path());
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&csv).unwrap().lines().count(), 124);
}

#[test]
fn test_seed_demo_refuses_bad_arguments() {
    let tmp = TempDir::new();
    for args in [
        &["seed-demo", "-n", "0"][..],
        &["seed-demo", "-n", "100001"],
        &["seed-demo", "-n", "abc"],
        &["seed-demo", "--seed"],
        &["seed-demo", "--unknown"],
    ] {
        let out = soilboring(args, tmp.path());
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("usage: soilboring seed-demo"));
    }
    assert!(!tmp.path().join("reports.csv").exists());
}

/// A one-request HTTP server on a free port that answers with `status_line`.
fn one_shot_server(status_line: &'static str) -> (u16, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let n = stream.read(&mut request).unwrap();
        let body = "{\"status\":\"ok\"}";
        let response = format!(
            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8_lossy(&request[..n]).into_owned()
    });
    (port, handle)
}

fn healthcheck(port: u16) -> Output {
    Command::new(env!("CARGO_BIN_EXE_soilboring"))
        .arg("healthcheck")
        .env("PORT", port.to_string())
        .output()
        .expect("run soilboring healthcheck")
}

#[test]
fn test_healthcheck_exit_status() {
    let (port, server) = one_shot_server("HTTP/1.1 200 OK");
    let out = healthcheck(port);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(server
        .join()
        .unwrap()
        .starts_with("GET /api/health HTTP/1.1\r\n"));

    let (port, server) = one_shot_server("HTTP/1.1 503 Service Unavailable");
    let out = healthcheck(port);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("503"));
    server.join().unwrap();

    // Nothing listening.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    assert_eq!(healthcheck(port).status.code(), Some(1));
}
