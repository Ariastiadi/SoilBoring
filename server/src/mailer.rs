//! Optional email (password-reset links, account requests), sent through any SMTP server
//! (port of `mailer.py`). Turned on by `SMTP_HOST` plus a known site address (`APP_BASE_URL`, or
//! Vercel's production domain). Same settings: `SMTP_PORT` (587), `SMTP_USER`, `SMTP_PASSWORD`,
//! `SMTP_FROM`, `SMTP_SSL` (implicit TLS; also used on port 465), otherwise STARTTLS.
//!
//! In the test suite (`SOILBORING_TESTING=1`) nothing is sent: messages go to an in-memory outbox
//! that the test-only endpoint `/api/__test__/mails` hands to the Python tests.

use std::sync::OnceLock;
use std::time::Duration;

use lettre::message::{header::ContentType, Mailbox};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::config;

/// Address used in links. Never taken from the request (Host header) to avoid link spoofing.
pub fn base_url() -> Option<String> {
    let configured = config::env_str("APP_BASE_URL");
    let configured = configured.trim_end_matches('/');
    if !configured.is_empty() {
        return Some(configured.to_string());
    }
    let vercel = config::env_str("VERCEL_PROJECT_PRODUCTION_URL");
    let vercel = vercel.trim_end_matches('/');
    (!vercel.is_empty()).then(|| format!("https://{vercel}"))
}

pub fn email_enabled() -> bool {
    !config::env_str("SMTP_HOST").is_empty() && base_url().is_some()
}

fn outbox() -> &'static Mutex<Vec<Value>> {
    static OUTBOX: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
    OUTBOX.get_or_init(|| Mutex::new(Vec::new()))
}

/// Test mode: the messages "sent" since the last call (and empties the outbox).
pub fn take_outbox() -> Vec<Value> {
    std::mem::take(&mut *outbox().lock())
}

/// Sends one plain-text message; `false` (and a log line) when it could not be sent. Blocking:
/// call it from a blocking task.
pub fn send(to: &str, subject: &str, body: &str) -> bool {
    if !email_enabled() {
        return false;
    }
    if config::testing() {
        outbox()
            .lock()
            .push(json!({"to": to, "subject": subject, "body": body}));
        return true;
    }
    let host = config::env_str("SMTP_HOST");
    let port_text = config::env("SMTP_PORT")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "587".into());
    let Ok(port) = crate::py::strip(&port_text).parse::<u16>() else {
        tracing::warn!("Could not send email to {to}: invalid SMTP_PORT {port_text:?}");
        return false;
    };
    let user = config::env_str("SMTP_USER");
    let password = config::env("SMTP_PASSWORD").unwrap_or_default();
    let from = config::env("SMTP_FROM").filter(|f| !f.is_empty());
    let sender = match from {
        Some(f) => crate::py::strip(&f).to_string(),
        None if !user.is_empty() => user.clone(),
        None => format!("no-reply@{host}"),
    };
    let use_ssl = port == 465
        || ["1", "true", "yes"].contains(&config::env_str("SMTP_SSL").to_lowercase().as_str());
    let result = (|| -> Result<(), String> {
        let from: Mailbox = sender.parse().map_err(|e| format!("invalid sender: {e}"))?;
        let to_box: Mailbox = to.parse().map_err(|e| format!("invalid recipient: {e}"))?;
        let message = Message::builder()
            .from(from)
            .to(to_box)
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(body.to_string())
            .map_err(|e| e.to_string())?;
        let builder = if use_ssl {
            SmtpTransport::relay(&host)
        } else {
            SmtpTransport::starttls_relay(&host)
        }
        .map_err(|e| e.to_string())?
        .port(port)
        .timeout(Some(Duration::from_secs(15)));
        let builder = if user.is_empty() {
            builder
        } else {
            builder.credentials(Credentials::new(user.clone(), password))
        };
        builder
            .build()
            .send(&message)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })();
    match result {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("Could not send email to {to}: {err}");
            false
        }
    }
}
