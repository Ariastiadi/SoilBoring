//! Approval flow of the ERP documents (port of `workflow.py`): the drafter submits, the reviewer
//! corrects, returns or forwards, the approver corrects, returns to the reviewer or approves.
//! Each step is kept in the record's history.

use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::fields::Entity;
use crate::records::{self, Record};
use crate::{docstore, entities, hooks, py};

pub const ACTIONS: [&str; 5] = ["submit", "review", "approve", "return", "reopen"];

/// Different people for each step unless company settings turn it off (very small teams).
fn separation() -> AppResult<bool> {
    let settings = records::get_singleton("settings")?.unwrap_or_default();
    Ok(settings.get("approval_separation") != Some(&Value::Bool(false)))
}

fn history(record: &Record) -> Vec<Value> {
    match record.get("wf_history") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn last(history: &[Value], step: &str) -> String {
    history
        .iter()
        .rev()
        .find(|h| h.get("action").and_then(Value::as_str) == Some(step))
        .map(|h| match h.get("by") {
            Some(v) if py::truthy(v) => py::str_of(v).to_lowercase(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// Actions this user may take on the record now.
pub fn allowed(
    entity: &Entity,
    record: &Record,
    role: &str,
    email: &str,
) -> AppResult<Vec<&'static str>> {
    if !entity.workflow {
        return Ok(Vec::new());
    }
    let state = records::wf_state(record);
    let history = history(record);
    let me = email.to_lowercase();
    let sep = separation()?;
    let mut out = Vec::new();
    if (state == "draft" || state == "returned")
        && records::can_write(entity, role, Some(record), email)
    {
        out.push("submit");
    }
    if state == "submitted" && entity.reviews(role) && !(sep && last(&history, "submit") == me) {
        out.extend(["review", "return"]);
    }
    if state == "reviewed"
        && entity.approves(role)
        && !(sep && (last(&history, "submit") == me || last(&history, "review") == me))
    {
        out.extend(["approve", "return"]);
    }
    if state == "approved" && entity.approves(role) {
        out.push("reopen");
    }
    Ok(out)
}

/// Takes one approval step; `Conflict` for a step that is not possible now.
pub fn act(
    entity_name: &str,
    record_id: &str,
    action: &str,
    note: &str,
    role: &str,
    email: &str,
) -> AppResult<Record> {
    let entity = entities::get(entity_name).ok_or(AppError::NotFound)?;
    if !entity.workflow {
        return Err(AppError::Conflict(
            "This record has no approval flow".into(),
        ));
    }
    if !ACTIONS.contains(&action) {
        return Err(AppError::Conflict("Unknown approval step".into()));
    }
    let note = py::truncate(py::strip(note), 1000);
    docstore::with_lock(&records::lock_name(entity_name), || {
        let mut record = records::get_record(entity_name, record_id)?;
        if !records::can_see(entity, role, &record, email) {
            return Err(AppError::NotFound);
        }
        if !allowed(entity, &record, role, email)?.contains(&action) {
            return Err(AppError::Conflict(
                "You cannot take this step on this record now".into(),
            ));
        }
        if (action == "return" || action == "reopen") && note.is_empty() {
            return Err(AppError::Conflict("Write the reason in the note".into()));
        }
        let state = records::wf_state(&record);
        let new = match action {
            "submit" => "submitted",
            "review" => "reviewed",
            "approve" => "approved",
            "reopen" => "draft",
            _ if state == "submitted" => "returned",
            _ => "submitted",
        };
        let mut history = history(&record);
        history.push(json!({
            "action": action, "from": state, "to": new, "by": email, "role": role, "note": note,
            "at": py::utc_now_iso_seconds(),
        }));
        let keep = history.len().saturating_sub(200);
        record.insert("wf_status".into(), json!(new));
        record.insert("wf_history".into(), Value::Array(history.split_off(keep)));
        record.insert("updated_at".into(), json!(py::utc_now_iso_seconds()));
        record.insert("updated_by".into(), json!(email));
        if let Some(hook) = hooks::action_hook(entity_name) {
            hook(&mut record, action, email, role)?;
        }
        records::write_record(entity_name, &record)?;
        Ok(record)
    })
}

/// Records waiting for this user: to review, to approve, or returned to the drafter.
pub fn inbox(role: &str, email: &str) -> AppResult<Vec<Value>> {
    let mut out: Vec<Value> = Vec::new();
    let me = email.to_lowercase();
    for (name, entity) in entities::all() {
        if !entity.workflow || !records::can_read(entity, role) {
            continue;
        }
        for r in records::list_records(name)? {
            if !records::can_see(entity, role, &r, email) {
                continue;
            }
            let state = records::wf_state(&r);
            let acts = allowed(entity, &r, role, email)?;
            let created_by = match r.get("created_by") {
                Some(v) if py::truthy(v) => py::str_of(v).to_lowercase(),
                _ => String::new(),
            };
            let mine = created_by == me;
            if ((state == "submitted" || state == "reviewed") && !acts.is_empty())
                || (state == "returned" && mine)
            {
                let history = history(&r);
                let last = history
                    .last()
                    .filter(|h| py::truthy(h))
                    .and_then(Value::as_object);
                let pick = |key: &str, fallback: &str| -> Value {
                    match last.and_then(|h| h.get(key)) {
                        Some(v) if py::truthy(v) => v.clone(),
                        _ => r.get(fallback).cloned().unwrap_or(Value::Null),
                    }
                };
                let note = match last.and_then(|h| h.get("note")) {
                    Some(v) if py::truthy(v) => v.clone(),
                    _ => json!(""),
                };
                let id = r.get("id").cloned().unwrap_or(Value::Null);
                let title = match r.get(&entity.title) {
                    Some(v) if py::truthy(v) => py::str_of(v),
                    _ => py::str_of(&id),
                };
                out.push(json!({
                    "entity": name, "id": id, "title": title, "label_one": entity.label_one, "state": state,
                    "since": pick("at", "updated_at"), "by": pick("by", "updated_by"), "note": note,
                }));
            }
        }
    }
    out.sort_by_key(|x| match x.get("since") {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => String::new(),
    });
    Ok(out)
}
