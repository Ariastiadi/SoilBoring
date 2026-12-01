//! Command line (port of `manage.py`):
//!
//! ```text
//! soilboring [serve]                          serve the API (HOST/PORT, default 0.0.0.0:8000)
//! soilboring create-user EMAIL [--role ROLE]  create an account (prompts for the password)
//! soilboring list-users                       list existing accounts
//! soilboring print-config                     the resolved storage and UI settings as JSON
//! ```

use std::process::ExitCode;

use serde_json::json;

const USAGE: &str = "usage: soilboring [serve | create-user EMAIL [--role {admin,manager,general,lab,finance}] | list-users | print-config]";
const CLI_ROLES: [&str; 5] = ["admin", "manager", "general", "lab", "finance"];

pub fn run(args: &[String]) -> ExitCode {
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
