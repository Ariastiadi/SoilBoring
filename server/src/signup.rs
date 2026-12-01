//! Account requests from the sign-in page (port of `signup.py`).
//!
//! Anyone can ask for an account; nobody gets in until an administrator approves the request and
//! chooses the role. The applicant's password is stored only as a hash and moves into users.json
//! on approval. The answer is the same whether or not the email already has an account or a
//! request; at most `SIGNUPS_PER_HOUR` requests per client address per hour and `MAX_PENDING`
//! open requests; requests older than `PENDING_DAYS` are dropped.

use std::collections::HashSet;
use std::sync::OnceLock;

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::error::{AppError, AppResult};
use crate::pyjson::{self, Style};
use crate::{auth, config, docstore, py, records};

pub const REQUESTS_DOC: &str = "signup_requests.json";
pub const MAX_PENDING: usize = 100;
pub const PENDING_DAYS: f64 = 30.0;
pub const SIGNUPS_PER_HOUR: usize = 5;

/// What the applicant says they do, and the role it suggests to the admin.
pub const DEPARTMENTS: [(&str, &str); 6] = [
    ("field", "general"),
    ("lab", "lab"),
    ("engineering", "manager"),
    ("finance", "finance"),
    ("management", "manager"),
    ("other", "general"),
];

fn department_role(department: &str) -> Option<&'static str> {
    DEPARTMENTS
        .iter()
        .find(|(d, _)| *d == department)
        .map(|(_, r)| *r)
}

fn disposable_domains() -> &'static HashSet<String> {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    SET.get_or_init(|| {
        include_str!("../data/disposable_domains.txt")
            .lines()
            .filter(|line| !py::strip(line).is_empty() && !line.starts_with('#'))
            .map(|line| py::strip(line).to_lowercase())
            .collect()
    })
}

/// A temporary-inbox address (mailinator, 10minutemail, ...), also on subdomains of such services.
pub fn is_disposable(email: &str) -> bool {
    let domain = email.rsplit('@').next().unwrap_or("");
    let domain = py::strip(domain).to_lowercase();
    let domain = domain.trim_end_matches('.');
    let parts: Vec<&str> = domain.split('.').collect();
    let blocked = disposable_domains();
    (0..parts.len().saturating_sub(1)).any(|i| blocked.contains(&parts[i..].join(".")))
}

/// Self sign-up is on unless `SELF_SIGNUP=false` or an admin switched it off in Company settings.
pub fn enabled() -> bool {
    let env = config::env("SELF_SIGNUP").unwrap_or_else(|| "true".into());
    if ["0", "false", "no", "off"].contains(&py::strip(&env).to_lowercase().as_str()) {
        return false;
    }
    let settings = records::get_singleton("settings").ok().flatten();
    settings.and_then(|s| s.get("self_signup").cloned()) != Some(Value::Bool(false))
}

fn at_of(entry: &Map<String, Value>) -> f64 {
    match entry.get("at") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => crate::calcbase::parse_py_float(s).unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

fn load() -> AppResult<IndexMap<String, Map<String, Value>>> {
    let mut out = IndexMap::new();
    let Some(text) = docstore::read_text(REQUESTS_DOC)? else {
        return Ok(out);
    };
    let Ok(Value::Array(data)) = serde_json::from_str::<Value>(&text) else {
        return Ok(out);
    };
    let cutoff = py::time_now() - PENDING_DAYS * 86400.0;
    for entry in data {
        let Value::Object(entry) = entry else {
            continue;
        };
        let Some(email) = entry.get("email").and_then(Value::as_str) else {
            continue;
        };
        if at_of(&entry) > cutoff {
            out.insert(email.to_lowercase(), entry);
        }
    }
    Ok(out)
}

fn sorted_by_at(requests: &IndexMap<String, Map<String, Value>>) -> Vec<&Map<String, Value>> {
    let mut items: Vec<&Map<String, Value>> = requests.values().collect();
    items.sort_by(|a, b| at_of(a).total_cmp(&at_of(b)));
    items
}

fn save(requests: &IndexMap<String, Map<String, Value>>) -> AppResult<()> {
    let items: Vec<Value> = sorted_by_at(requests)
        .into_iter()
        .map(|m| Value::Object(m.clone()))
        .collect();
    docstore::write_text(
        REQUESTS_DOC,
        &(pyjson::dumps(&Value::Array(items), Style::INDENT2) + "\n"),
        true,
    )?;
    Ok(())
}

/// Stores a request; `true` when a new one was stored. Errors only for problems the applicant
/// can fix, or the limits.
pub fn submit(
    email: &str,
    password: &str,
    name: &str,
    department: &str,
    note: &str,
    source: &str,
) -> AppResult<bool> {
    if !enabled() {
        return Err(AppError::http(
            403,
            "Account requests are switched off; ask an administrator for an account",
        ));
    }
    let email = auth::normalize_email(email).map_err(|e| AppError::http(400, e))?;
    if is_disposable(&email) {
        return Err(AppError::http(
            400,
            "Use your work or personal email address, not a temporary inbox",
        ));
    }
    let name = py::collapse_ws(name);
    if py::len(&name) < 2 {
        return Err(AppError::http(400, "Enter your full name"));
    }
    let department = if department_role(department).is_some() {
        department
    } else {
        "other"
    };
    if py::len(password) < auth::MIN_PASSWORD_LENGTH {
        return Err(AppError::http(
            400,
            format!(
                "Password must be at least {} characters",
                auth::MIN_PASSWORD_LENGTH
            ),
        ));
    }
    // Counted before the (slow) password hash, so the form cannot be used to load the server.
    if !auth::allow_signup(source, SIGNUPS_PER_HOUR)? {
        return Err(AppError::http(
            429,
            "Too many account requests from this connection. Try again in an hour.",
        )
        .with_header("Retry-After", "3600"));
    }
    let password_hash = auth::hash_new_password(password)?;
    if auth::user_exists(&email)? {
        return Ok(false); // same answer as a new request: the form does not reveal existing accounts
    }
    docstore::with_lock(REQUESTS_DOC, || {
        let mut requests = load()?;
        if requests.contains_key(&email.to_lowercase()) {
            return Ok(false); // the first request stands
        }
        if requests.len() >= MAX_PENDING {
            return Err(AppError::http(
                503,
                "Too many account requests are waiting. Ask an administrator for an account.",
            ));
        }
        let entry = json!({
            "email": email,
            "name": py::truncate(&name, 120),
            "department": department,
            "note": py::truncate(&py::collapse_ws(note), 300),
            "password": password_hash,
            "at": py::time_now(),
        });
        if let Value::Object(entry) = entry {
            requests.insert(email.to_lowercase(), entry);
        }
        save(&requests)?;
        Ok(true)
    })
}

fn text_or(entry: &Map<String, Value>, key: &str, default: &str) -> String {
    match entry.get(key) {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => default.to_string(),
    }
}

/// Open requests for the admin, oldest first, without the password hash.
pub fn pending() -> AppResult<Vec<Value>> {
    let requests = load()?;
    Ok(sorted_by_at(&requests)
        .into_iter()
        .map(|r| {
            let department = text_or(r, "department", "other");
            let at = chrono::DateTime::from_timestamp(at_of(r).floor() as i64, 0).unwrap_or_default();
            json!({
                "email": r.get("email").cloned().unwrap_or(Value::Null),
                "name": if py::truthy_opt(r.get("name")) { r["name"].clone() } else { json!("") },
                "department": if py::truthy_opt(r.get("department")) { r["department"].clone() } else { json!("other") },
                "suggested_role": department_role(&department).unwrap_or("general"),
                "note": if py::truthy_opt(r.get("note")) { r["note"].clone() } else { json!("") },
                "requested_at": at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            })
        })
        .collect())
}

fn take(email: &str) -> AppResult<Option<Map<String, Value>>> {
    docstore::with_lock(REQUESTS_DOC, || {
        let mut requests = load()?;
        let found = requests.shift_remove(&py::strip(email).to_lowercase());
        if found.is_some() {
            save(&requests)?;
        }
        Ok(found)
    })
}

pub fn approve(email: &str, role: &str) -> AppResult<Value> {
    let request = take(email)?.ok_or_else(|| AppError::http(404, "Account request not found"))?;
    let req_email = request
        .get("email")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let password = request.get("password").map(py::str_of).unwrap_or_default();
    let name = text_or(&request, "name", "");
    match auth::create_user_with_hash(&req_email, &password, role, &name) {
        Ok(created) => Ok(created),
        Err(err @ AppError::Http { .. }) => {
            if auth::user_exists(&req_email)? {
                return Err(err);
            }
            // e.g. a wrong role: keep the request for another try
            docstore::with_lock(REQUESTS_DOC, || {
                let mut requests = load()?;
                requests.entry(req_email.to_lowercase()).or_insert(request);
                save(&requests)
            })?;
            Err(err)
        }
        Err(err) => Err(err),
    }
}

pub fn reject(email: &str) -> AppResult<()> {
    if take(email)?.is_none() {
        return Err(AppError::http(404, "Account request not found"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_inboxes() {
        assert!(
            is_disposable("a@mailinator.com")
                && is_disposable("x@sub.10minutemail.com")
                && is_disposable("y@MAILINATOR.COM")
        );
        assert!(!is_disposable("a@gmail.com") && !is_disposable("budi@contoh.co.id"));
    }
}
