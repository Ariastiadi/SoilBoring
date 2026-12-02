//! Command line:
//!
//! ```text
//! soilboring [serve]                          serve the API (HOST/PORT, default 0.0.0.0:8000)
//! soilboring create-user EMAIL [--role ROLE]  create an account (prompts for the password)
//! soilboring list-users                       list existing accounts
//! soilboring print-config                     the resolved storage and UI settings as JSON
//! soilboring seed-demo [-n N] [--seed S] [--force]
//!                                             synthetic demo logs (refuses to overwrite logs)
//! soilboring healthcheck                      GET http://127.0.0.1:$PORT/api/health; exit 0 or 1
//! ```

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::json;

const USAGE: &str = "usage: soilboring [serve | create-user EMAIL [--role {admin,manager,general,lab,finance}] | list-users | print-config | seed-demo [-n COUNT] [--seed SEED] [--force] | healthcheck]";
const SEED_USAGE: &str = "usage: soilboring seed-demo [-h] [-n COUNT] [--seed SEED] [--force]";
const SEED_HELP: &str =
    "Generate synthetic demo borehole logs into the log store (DATA_DIR/reports.csv, or the
database when DATABASE_URL is set).

    soilboring seed-demo            # 123 logs, refuses to overwrite existing data
    soilboring seed-demo --force    # overwrite
    soilboring seed-demo -n 40 --seed 7

The data is random and only meant for trying the dashboards; it is deterministic for a
given --seed so screenshots and tests are reproducible.

options:
  -h, --help            show this help message and exit
  -n, --count COUNT     number of logs (1-100000)
  --seed SEED
  --force               overwrite an existing reports.csv";
const CLI_ROLES: [&str; 5] = ["admin", "manager", "general", "lab", "finance"];
/// Connect, write and read limit of `healthcheck` (the container check allows 5 s in total).
const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(3);

pub fn run(args: &[String]) -> ExitCode {
    // No runtime and no store: the container health check runs often and must stay cheap.
    if args.first().map(String::as_str) == Some("healthcheck") {
        return healthcheck();
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let command = args.first().map(String::as_str).unwrap_or("serve");
    let result = runtime.block_on(async {
        match command {
            "serve" => crate::app::serve().await.map(|_| ExitCode::SUCCESS),
            "list-users" => {
                open_store().await?;
                let users = crate::error::blocking(crate::auth::list_users).await.map_err(|e| anyhow::anyhow!(e.detail_text()))?;
                for user in users {
                    println!("{}\t{}", crate::py::str_of(&user["email"]), crate::py::str_of(&user["role"]));
                }
                Ok(ExitCode::SUCCESS)
            }
            "create-user" => create_user(&args[1..]).await,
            "seed-demo" => seed_demo(&args[1..]).await,
            "print-config" => {
                let settings = crate::docstore::StoreSettings::from_env();
                let out = json!({
                    "data_dir": settings.data_path.display().to_string(),
                    "database": settings.use_database(),
                    "on_vercel": settings.on_vercel,
                    "frontend_dist": crate::app::ui_dir_configured().map(|p| p.display().to_string()),
                });
                println!("{out}");
                Ok(ExitCode::SUCCESS)
            }
            "-h" | "--help" | "help" => {
                println!("{USAGE}");
                Ok(ExitCode::SUCCESS)
            }
            other => {
                eprintln!("{USAGE}\nsoilboring: error: unknown command {other:?}");
                Ok(ExitCode::from(2))
            }
        }
    });
    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn open_store() -> anyhow::Result<()> {
    crate::docstore::init(&crate::docstore::StoreSettings::from_env())?;
    Ok(())
}

async fn create_user(args: &[String]) -> anyhow::Result<ExitCode> {
    let mut email = None;
    let mut role = "general".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--role" => {
                i += 1;
                role = args.get(i).cloned().unwrap_or_default();
            }
            flag if flag.starts_with("--role=") => role = flag["--role=".len()..].to_string(),
            value if email.is_none() => email = Some(value.to_string()),
            extra => {
                eprintln!("{USAGE}\nsoilboring: error: unrecognized arguments: {extra}");
                return Ok(ExitCode::from(2));
            }
        }
        i += 1;
    }
    let Some(email) = email else {
        eprintln!("{USAGE}\nsoilboring: error: the following arguments are required: email");
        return Ok(ExitCode::from(2));
    };
    if !CLI_ROLES.contains(&role.as_str()) {
        eprintln!("{USAGE}\nsoilboring: error: argument --role: invalid choice: {role:?}");
        return Ok(ExitCode::from(2));
    }
    open_store().await?;
    let password = rpassword::prompt_password("Password: ")?;
    if password != rpassword::prompt_password("Repeat password: ")? {
        eprintln!("Passwords do not match.");
        return Ok(ExitCode::FAILURE);
    }
    match crate::error::blocking(move || crate::auth::create_user(&email, &password, &role)).await {
        Ok((email, role)) => {
            println!("Created {role} account for {email}");
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("Error: {}", err.detail_text());
            Ok(ExitCode::FAILURE)
        }
    }
}

/// The port the server listens on (`PORT`, default 8000), as `serve` reads it.
fn server_port() -> u16 {
    std::env::var("PORT")
        .ok()
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or(8000)
}

/// `GET http://127.0.0.1:$PORT/api/health` with a short timeout: exit 0 when the server answers
/// 200, otherwise 1 (with the reason on stderr). Used by the Docker HEALTHCHECK, so the image
/// needs no curl.
fn healthcheck() -> ExitCode {
    let port = server_port();
    match health_status(port) {
        Ok(200) => ExitCode::SUCCESS,
        Ok(status) => {
            eprintln!("healthcheck: /api/health answered {status}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("healthcheck: 127.0.0.1:{port}: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The HTTP status of `GET /api/health` on the local server.
fn health_status(port: u16) -> std::io::Result<u16> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HEALTHCHECK_TIMEOUT)?;
    stream.set_read_timeout(Some(HEALTHCHECK_TIMEOUT))?;
    stream.set_write_timeout(Some(HEALTHCHECK_TIMEOUT))?;
    stream.write_all(
        format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )?;
    // The status line is all that is needed; read at most a small, fixed amount.
    let mut head = Vec::with_capacity(64);
    let mut buf = [0u8; 64];
    while !head.contains(&b'\n') && head.len() < 1024 {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&head);
    let mut parts = line.split_whitespace();
    match (
        parts.next(),
        parts.next().and_then(|s| s.parse::<u16>().ok()),
    ) {
        (Some(version), Some(status)) if version.starts_with("HTTP/") => Ok(status),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not an HTTP response",
        )),
    }
}

/// `seed-demo`: synthetic demo logs. Like the earlier script: existing logs are kept unless
/// `--force` is given (exit 1), and the count must be 1..=100000 (exit 2).
async fn seed_demo(args: &[String]) -> anyhow::Result<ExitCode> {
    let usage_error = |message: String| {
        eprintln!("{SEED_USAGE}\nsoilboring seed-demo: error: {message}");
        Ok(ExitCode::from(2))
    };
    let mut count = i64::from(crate::seed_demo::DEFAULT_COUNT);
    let mut seed = crate::seed_demo::DEFAULT_SEED;
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg, None),
        };
        match name {
            "-h" | "--help" => {
                println!("{SEED_USAGE}\n\n{SEED_HELP}");
                return Ok(ExitCode::SUCCESS);
            }
            "--force" if inline.is_none() => force = true,
            "-n" | "--count" | "--seed" => {
                let label = if name == "--seed" {
                    "--seed"
                } else {
                    "-n/--count"
                };
                let value = match inline {
                    Some(value) => value,
                    None => {
                        i += 1;
                        match args.get(i) {
                            Some(value) => value.clone(),
                            None => {
                                return usage_error(format!(
                                    "argument {label}: expected one argument"
                                ))
                            }
                        }
                    }
                };
                let Ok(number) = value.trim().parse::<i64>() else {
                    return usage_error(format!(
                        "argument {label}: invalid int value: {}",
                        crate::py::repr_str(&value)
                    ));
                };
                if name == "--seed" {
                    seed = number;
                } else {
                    count = number;
                }
            }
            _ => return usage_error(format!("unrecognized arguments: {arg}")),
        }
        i += 1;
    }
    open_store().await?;
    let location = crate::seed_demo::store_label();
    if crate::error::blocking(crate::seed_demo::logs_exist)
        .await
        .map_err(|e| anyhow::anyhow!(e.detail_text()))?
        && !force
    {
        eprintln!("Logs already exist in {location}; use --force to overwrite.");
        return Ok(ExitCode::FAILURE);
    }
    let max = i64::from(crate::seed_demo::MAX_COUNT);
    if !(1..=max).contains(&count) {
        return usage_error(format!("--count must be between 1 and {max}"));
    }
    let n = count as u32;
    crate::error::blocking(move || crate::seed_demo::write(n, seed))
        .await
        .map_err(|e| anyhow::anyhow!(e.detail_text()))?;
    println!("Wrote {count} synthetic logs to {location}");
    Ok(ExitCode::SUCCESS)
}
