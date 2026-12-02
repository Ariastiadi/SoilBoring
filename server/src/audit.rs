//! Activity log: who changed what, and when (port of `audit.py`).
//!
//! Every change to logs, depth data, photos, records and accounts is appended to one document
//! (`audit.json`, newest last); the newest `MAX_EVENTS` entries are kept. Events anyone can
//! trigger without signing in (password-reset mails, account requests) go to a separate, smaller
//! log, so flooding them can never push real history out of the main log. Passwords, codes and
//! file contents are never written here.

use serde_json::{json, Map, Value};

use crate::error::AppResult;
use crate::{docstore, py, pyjson};

pub const DOC: &str = "audit.json";
pub const MAX_EVENTS: usize = 5000;
pub const PUBLIC_DOC: &str = "audit_public.json";
pub const MAX_PUBLIC_EVENTS: usize = 500;
const ACCOUNT_PREFIXES: [&str; 2] = ["account.", "user."];

pub fn is_account_event(event: &Value) -> bool {
    let action = event.get("action").map(py::str_of).unwrap_or_default();
    ACCOUNT_PREFIXES.iter().any(|p| action.starts_with(p))
}

/// The events of one log document (empty when missing or unreadable).
pub fn load(doc: &str) -> AppResult<Vec<Value>> {
    let Some(text) = docstore::read_text(doc)? else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(events)) => Ok(events),
        _ => Ok(Vec::new()),
    }
}

/// Appends one event. Never fails: a failing activity log must not block the change itself.
/// `public`: the event can be triggered without signing in.
pub fn record(user: &str, action: &str, target: &str, changes: Option<Value>, public: bool) {
    let (doc, limit) = if public {
        (PUBLIC_DOC, MAX_PUBLIC_EVENTS)
    } else {
        (DOC, MAX_EVENTS)
    };
    let mut event = Map::new();
    event.insert("at".into(), json!(py::utc_now_iso_seconds()));
    event.insert("user".into(), json!(user));
    event.insert("action".into(), json!(action));
    event.insert("target".into(), json!(target));
    if let Some(changes) = changes.filter(py::truthy) {
        event.insert("changes".into(), changes);
    }
    let result = docstore::with_lock(doc, || -> AppResult<()> {
        let mut events = load(doc)?;
        events.push(Value::Object(event));
        if events.len() > limit {
            events.drain(..events.len() - limit);
        }
        docstore::write_text(doc, &pyjson::compact(&Value::Array(events)), false)?;
        Ok(())
    });
    if let Err(err) = result {
        tracing::error!("Could not write the activity log: {err}");
    }
}

/// `{field: [old, new]}` for the fields that changed.
pub fn diff(
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    keys: Option<&[&str]>,
) -> Map<String, Value> {
    let mut all: Vec<String> = match keys {
        Some(keys) if !keys.is_empty() => keys.iter().map(|k| k.to_string()).collect(),
        _ => {
            let mut k: Vec<String> = before.keys().chain(after.keys()).cloned().collect();
            k.sort();
            k.dedup();
            k
        }
    };
    let mut out = Map::new();
    for key in all.drain(..) {
        let old = before.get(&key).cloned().unwrap_or(Value::Null);
        let new = after.get(&key).cloned().unwrap_or(Value::Null);
        if or_empty(&old) != or_empty(&new) && old != new {
            out.insert(key, json!([old, new]));
        }
    }
    out
}

/// `x or ""`.
fn or_empty(value: &Value) -> Value {
    if py::truthy(value) {
        value.clone()
    } else {
        json!("")
    }
}

fn text_of(event: &Value, key: &str) -> String {
    event.get(key).map(py::str_of).unwrap_or_default()
}

/// Newest first. `logs_only` leaves out account events (for non-admin users).
pub fn list_events(
    target: Option<&str>,
    user: Option<&str>,
    limit: usize,
    logs_only: bool,
) -> AppResult<Vec<Value>> {
    let mut events = load(DOC)?;
    if !logs_only {
        events.extend(load(PUBLIC_DOC)?);
    }
    events.sort_by_key(|e| text_of(e, "at"));
    if logs_only {
        events.retain(|e| !is_account_event(e));
    }
    if let Some(target) = target.filter(|t| !t.is_empty()) {
        let wanted = py::strip(target).to_lowercase();
        events.retain(|e| text_of(e, "target").to_lowercase() == wanted);
    }
    if let Some(user) = user.filter(|u| !u.is_empty()) {
        let who = py::strip(user).to_lowercase();
        events.retain(|e| text_of(e, "user").to_lowercase() == who);
    }
    let start = events.len().saturating_sub(limit);
    let mut out = events.split_off(start);
    out.reverse();
    Ok(out)
}
