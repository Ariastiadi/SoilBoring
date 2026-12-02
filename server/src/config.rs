//! Environment-driven settings shared by several modules (port of `config.py`).
//!
//! Every setting is read through [`env`], never cached, so a value changed while the server runs
//! (only possible in the test suite, see [`set_test_override`]) takes effect at once, like
//! `monkeypatch.setenv` does for the Python server.

use std::collections::HashMap;
use std::sync::OnceLock;

use chrono::{NaiveDate, NaiveDateTime, Utc};
use chrono_tz::Tz;
use parking_lot::RwLock;

pub const APP_NAME: &str = "Soil Boring Ops";

/// True when `SOILBORING_TESTING=1` (set by the test suite: environment overrides and the mail
/// outbox are enabled).
pub fn testing() -> bool {
    std::env::var("SOILBORING_TESTING").is_ok_and(|v| v == "1")
}

/// Test-only overrides of environment variables: name → value (`None` = unset).
fn overrides() -> &'static RwLock<HashMap<String, Option<String>>> {
    static MAP: OnceLock<RwLock<HashMap<String, Option<String>>>> = OnceLock::new();
    MAP.get_or_init(|| RwLock::new(HashMap::new()))
}

/// `os.environ.get(name)`, with the test overrides applied in test mode.
pub fn env(name: &str) -> Option<String> {
    if testing() {
        if let Some(value) = overrides().read().get(name) {
            return value.clone();
        }
    }
    std::env::var(name).ok()
}

/// `os.environ.get(name) or ""` stripped.
pub fn env_str(name: &str) -> String {
    env(name)
        .map(|v| crate::py::strip(&v).to_string())
        .unwrap_or_default()
}

/// Sets (or with `None` unsets) an environment variable for this process in test mode only.
pub fn set_test_override(name: &str, value: Option<String>) {
    if testing() {
        overrides().write().insert(name.to_string(), value);
    }
}

/// Drops every test override.
pub fn clear_test_overrides() {
    overrides().write().clear();
}

/// `ORG_NAME`: shown in exports (e.g. the AGS4 "data file producer"); empty = the app name.
pub fn org_name() -> String {
    env_str("ORG_NAME")
}

/// `"<org> - Soil Boring Ops"` or the app name.
pub fn producer_name() -> String {
    let org = org_name();
    if org.is_empty() {
        APP_NAME.to_string()
    } else {
        format!("{org} - {APP_NAME}")
    }
}

/// True when the server itself can answer AI questions (`OLLAMA_URL` is set).
pub fn ai_server_configured() -> bool {
    !env_str("OLLAMA_URL").is_empty()
}

/// The time zone name in use (`APP_TIMEZONE`, default Asia/Jakarta, unknown names → UTC).
pub fn timezone_label() -> String {
    let name = env_str("APP_TIMEZONE");
    let name = if name.is_empty() {
        "Asia/Jakarta".to_string()
    } else {
        name
    };
    if name.parse::<Tz>().is_ok() {
        name
    } else {
        static WARNED: OnceLock<()> = OnceLock::new();
        WARNED.get_or_init(|| tracing::warn!("Unknown APP_TIMEZONE {name:?}; using UTC"));
        "UTC".to_string()
    }
}

/// The application time zone.
pub fn app_timezone() -> Tz {
    timezone_label().parse::<Tz>().unwrap_or(chrono_tz::UTC)
}

/// Naive local "now" (the CSV dates are naive local dates).
pub fn local_now() -> NaiveDateTime {
    Utc::now().with_timezone(&app_timezone()).naive_local()
}

/// Local "today".
pub fn local_today() -> NaiveDate {
    local_now().date()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn producer_name_without_org() {
        if org_name().is_empty() {
            assert_eq!(producer_name(), APP_NAME);
        }
    }
}
