//! Laboratory quality controls after ISO/IEC 17025:2017 (port of `erp_lab.py`, entities in
//! `entities_lab.py`; SNI ISO/IEC 17025:2017 is the identical national adoption):
//!
//! * sample receipt (7.4): unambiguous identification, condition on arrival and deviations, the
//!   customer consulted when an item is doubtful, storage, chain of custody, retention and
//!   disposal;
//! * review and authorisation of results before release (7.8.1.1) with the date and the person
//!   responsible (7.5.1); results changed after authorisation have to be authorised again (7.5.2);
//! * metrological traceability through calibrated equipment (6.4, 6.5): the equipment used must
//!   have been in calibration on the test date; equipment that failed calibration is out of
//!   service (6.4.9);
//! * nonconforming work and corrective action (7.10, 8.7).
//!
//! The `compute_*` functions are compute hooks; the live views are used by `routers/erp_ops.rs`.
//! Warnings use the same `{"text", "vars", "money"}` shape as `erp_ops`.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use serde_json::{json, Map, Value};

use crate::erp_ops::{
    add_months, date_of, eq_opt, filled, is, is_in, iso, lab_authorisation_mode, list, num,
    or_value, record_or_empty, role_of, rows, separation_on, set_warnings, text, today, truthy,
    val, warn,
};
use crate::error::{AppError, AppResult};
use crate::py;
use crate::records::{self, Record};

pub const AUTHORISERS: [&str; 3] = ["admin", "manager", "lab"];
pub const CLOSERS: [&str; 2] = ["admin", "manager"];

/// A change to any of these after authorisation means the result has to be reviewed again.
pub const REVIEWED_FIELDS: [&str; 6] = [
    "test_type",
    "raw",
    "borehole_id",
    "sample_ref",
    "depth_top",
    "depth_base",
];

fn error(message: impl Into<String>) -> AppError {
    AppError::Invalid(message.into())
}

/// None, empty text, an unticked box, or a list or dict holding only blanks (a worksheet with
/// nothing filled in).
pub fn blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Object(m)) => m.values().all(|v| blank(Some(v))),
        Some(Value::Array(a)) => a.iter().all(|v| blank(Some(v))),
        Some(_) => false,
    }
}

/// The value without its blank entries, so `{}` and `{"a": None}` compare equal.
fn strip_blanks(value: &Value) -> Value {
    match value {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(_, v)| !blank(Some(v)))
                .map(|(k, v)| (k.clone(), strip_blanks(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(strip_blanks).collect()),
        other => other.clone(),
    }
}

pub fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    if blank(a) && blank(b) {
        return true;
    }
    let a = a.map_or(Value::Null, strip_blanks);
    let b = b.map_or(Value::Null, strip_blanks);
    eq_opt(Some(&a), Some(&b))
}

fn previous(entity: &str, record: &Record) -> AppResult<Record> {
    record_or_empty(entity, &text(record, "id"))
}

fn key(value: Option<&Value>) -> String {
    py::strip(&py::str_or_empty(value)).to_lowercase()
}

// --------------------------------------------------------------------------- calibration on a date

/// Calibration status of one equipment item on a date, from the last calibration on the equipment
/// card and the completed calibration work orders up to that date: not_required (no interval),
/// not_calibrated (none on record), failed (the latest calibration failed: out of service),
/// overdue (the interval had run out) or ok (ISO/IEC 17025 6.4.6–6.4.9, 6.4.13 e).
pub fn calibration_on(eq: &Record, orders: &[Record], when: NaiveDate) -> AppResult<Record> {
    let months = crate::erp_ops::int_of(eq, "calibration_months");
    let mut out = Map::new();
    out.insert("equipment_id".into(), val(eq, "id"));
    out.insert("code".into(), val(eq, "code"));
    out.insert("name".into(), val(eq, "name"));
    out.insert("status".into(), json!("not_required"));
    out.insert("last".into(), Value::Null);
    out.insert("due".into(), Value::Null);
    if months == 0 {
        return Ok(out);
    }
    let mut events: Vec<(NaiveDate, bool)> = Vec::new();
    if let Some(card) = date_of(eq, "last_calibration").filter(|c| *c <= when) {
        events.push((card, true));
    }
    for wo in orders {
        if !eq_opt(wo.get("equipment_id"), eq.get("id"))
            || !is(wo, "type", "calibration")
            || !is(wo, "status", "completed")
        {
            continue;
        }
        if let Some(done) = date_of(wo, "completed_date").filter(|x| *x <= when) {
            events.push((done, !is(wo, "calibration_result", "fail")));
        }
    }
    // A pass on the same day as a fail (adjusted, then passed) comes last.
    let Some((last, passed)) = events.iter().copied().max() else {
        out.insert("status".into(), json!("not_calibrated"));
        return Ok(out);
    };
    out.insert("last".into(), json!(iso(last)));
    if !passed {
        out.insert("status".into(), json!("failed"));
        return Ok(out);
    }
    let due = add_months(last, months)?;
    out.insert("due".into(), json!(iso(due)));
    out.insert(
        "status".into(),
        json!(if when > due { "overdue" } else { "ok" }),
    );
    Ok(out)
}

fn test_date(test: &Record) -> Option<NaiveDate> {
    date_of(test, "tested").or_else(|| date_of(test, "received"))
}

/// The laboratory tests that used an equipment item since its last good calibration.
#[derive(Debug, Clone)]
pub struct Affected {
    pub since: Option<NaiveDate>,
    pub tests: Vec<Value>,
}

/// Laboratory tests that used this equipment after its last passed calibration before a failed
/// one (ISO/IEC 17025 6.4.9: examine the effect of the defect on earlier results).
pub fn tests_since_last_good_calibration(
    eq: &Record,
    orders: &[Record],
    failed_on: NaiveDate,
    exclude_wo: Option<&Value>,
) -> AppResult<Affected> {
    tests_since_of(eq, orders, failed_on, exclude_wo, &list("lab_tests")?)
}

/// [`tests_since_last_good_calibration`] over given laboratory tests.
pub fn tests_since_of(
    eq: &Record,
    orders: &[Record],
    failed_on: NaiveDate,
    exclude_wo: Option<&Value>,
    tests: &[Record],
) -> AppResult<Affected> {
    let mut good: Vec<NaiveDate> = orders
        .iter()
        .filter(|w| {
            !eq_opt(w.get("id"), exclude_wo)
                && eq_opt(w.get("equipment_id"), eq.get("id"))
                && is(w, "type", "calibration")
                && is(w, "status", "completed")
                && !is(w, "calibration_result", "fail")
        })
        .filter_map(|w| date_of(w, "completed_date"))
        .collect();
    good.extend(date_of(eq, "last_calibration"));
    let since = good.into_iter().filter(|x| *x <= failed_on).max();
    let mut hits = Vec::new();
    for t in tests {
        if !rows(t, "equipment_used")
            .iter()
            .any(|r| eq_opt(r.get("equipment_id"), eq.get("id")))
        {
            continue;
        }
        if let Some(when) = test_date(t) {
            if when <= failed_on && since.is_none_or(|s| when >= s) {
                hits.push(
                    json!({"id": val(t, "id"), "sample_ref": val(t, "sample_ref"),
                    "borehole_id": val(t, "borehole_id"), "date": iso(when)}),
                );
            }
        }
    }
    Ok(Affected { since, tests: hits })
}

// --------------------------------------------------------------------------- laboratory test

fn find_receipt(record: &Record) -> AppResult<Option<Record>> {
    if truthy(record, "receipt_id") {
        return match records::get_record("sample_receipts", &py::str_of(&val(record, "receipt_id")))
        {
            Ok(r) => Ok(Some(r)),
            Err(AppError::NotFound) => Ok(None),
            Err(e) => Err(e),
        };
    }
    let mut same: Vec<Record> = list("sample_receipts")?
        .into_iter()
        .filter(|r| {
            key(r.get("borehole_id")) == key(record.get("borehole_id"))
                && key(r.get("sample_ref")) == key(record.get("sample_ref"))
        })
        .collect();
    if same.len() > 1 && !py::is_none_or_empty_str(record.get("depth_top")) {
        let depth = num(record, "depth_top");
        let near: Vec<Record> = same
            .iter()
            .filter(|r| (num(r, "depth_top") - depth).abs() < 0.01)
            .cloned()
            .collect();
        if !near.is_empty() {
            same = near;
        }
    }
    let mut best: Option<(Record, String)> = None;
    for r in same {
        let k = text(&r, "received_on");
        if best.as_ref().is_none_or(|(_, b)| k > *b) {
            best = Some((r, k));
        }
    }
    Ok(best.map(|(r, _)| r))
}

pub const DEVIATIONS: [(&str, &str); 9] = [
    ("seal_broken", "Seal or cap broken"),
    ("container_damaged", "Tube or container damaged"),
    ("disturbed", "Sample disturbed"),
    ("moisture_loss", "Moisture loss / dried out"),
    ("insufficient", "Not enough material for the tests"),
    ("label", "Label missing or unclear"),
    ("mismatch", "Does not match the description or request"),
    ("late", "Arrived later than the allowed time"),
    ("other", "Other"),
];

/// Disclaimer for the report when the customer asked for testing despite a deviation (7.4.3).
pub fn receipt_disclaimer(receipt: &Record) -> String {
    if !is(receipt, "condition", "deviation") || !is(receipt, "decision", "test_with_disclaimer") {
        return String::new();
    }
    let found = match receipt.get("deviations") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|d| {
                let code = py::str_of(d);
                DEVIATIONS
                    .iter()
                    .find(|(k, _)| d.as_str() == Some(*k))
                    .map_or(code, |(_, label)| label.to_string())
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    };
    let note = py::strip(&text(receipt, "condition_note")).to_string();
    let detail = [found, note]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    format!("Sample received with deviations from the specified conditions ({detail}); the customer asked for testing. Results may be affected.")
}

pub fn compute_lab_test(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let previous = previous("lab_tests", record)?;
    let status = record
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let status_is = |set: &[&str]| {
        record
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|x| set.contains(&x))
    };
    let testing_or_done = status_is(&["testing", "done"]);

    // Sample receipt (7.4)
    let receipt = find_receipt(record)?.filter(|r| !r.is_empty());
    let receipt_id = receipt
        .as_ref()
        .map_or(json!(""), |r| or_value(&[r.get("id")], json!("")));
    record.insert("receipt_id".into(), receipt_id);
    record.insert(
        "report_disclaimer".into(),
        json!(receipt.as_ref().map_or(String::new(), receipt_disclaimer)),
    );
    if let Some(receipt) = &receipt {
        if !truthy(record, "received") {
            record.insert(
                "received".into(),
                or_value(&[receipt.get("received_on")], json!("")),
            );
        }
        if is(receipt, "condition", "deviation") && testing_or_done {
            if is(receipt, "decision", "do_not_test") {
                warn(
                    &mut warnings,
                    "The sample receipt says this sample must not be tested",
                    &[],
                    vec![],
                );
            } else if is(receipt, "decision", "return") {
                warn(
                    &mut warnings,
                    "The sample receipt says this sample is to be returned to the customer",
                    &[],
                    vec![],
                );
            } else if !truthy(receipt, "decision") {
                warn(&mut warnings,
                    "The sample arrived with deviations and the customer has not decided yet (ISO/IEC 17025 7.4.3)",
                    &[], vec![]);
            }
        }
    }

    // Dates and the people responsible (7.5.1)
    let (received, tested) = (date_of(record, "received"), date_of(record, "tested"));
    if let (Some(r), Some(t)) = (received, tested) {
        if t < r {
            return Err(error("Tested on is before received on"));
        }
    }
    if status == "done" && tested.is_none() {
        warn(
            &mut warnings,
            "Enter the test date (ISO/IEC 17025 7.5.1)",
            &[],
            vec![],
        );
    }

    // Equipment used and its calibration on the test date (6.4, 6.5)
    let used: Vec<Record> = rows(record, "equipment_used")
        .into_iter()
        .cloned()
        .collect();
    let has_rows = truthy(record, "equipment_used");
    let when = tested.or_else(|| testing_or_done.then(today));
    let mut checks: Vec<Value> = Vec::new();
    if let Some(when) = when.filter(|_| has_rows) {
        let equipment: HashMap<String, Record> = list("equipment")?
            .into_iter()
            .map(|e| (text(&e, "id"), e))
            .collect();
        let orders = list("work_orders")?;
        let mut seen: HashSet<String> = HashSet::new();
        for row in &used {
            let Some(eq) = row
                .get("equipment_id")
                .filter(|v| py::truthy(v))
                .and_then(Value::as_str)
                .and_then(|id| equipment.get(id))
            else {
                continue;
            };
            let eid = text(eq, "id");
            if seen.contains(&eid) {
                continue;
            }
            seen.insert(eid);
            let cal = calibration_on(eq, &orders, when)?;
            let label = format!(
                "{} {}",
                py::str_of(&val(eq, "code")),
                py::str_of(&val(eq, "name"))
            );
            let day = json!(iso(when));
            match cal.get("status").and_then(Value::as_str).unwrap_or("") {
                "overdue" => warn(&mut warnings,
                    "{equipment} was out of calibration on {date} (due {due}): the result is not traceable; raise a nonconformity (ISO/IEC 17025 6.4, 7.10)",
                    &[], vec![("equipment", json!(label)), ("date", day), ("due", val(&cal, "due"))]),
                "not_calibrated" => warn(&mut warnings, "{equipment} has no calibration on record before {date}", &[],
                    vec![("equipment", json!(label)), ("date", day)]),
                "failed" => warn(&mut warnings,
                    "{equipment} failed its last calibration before {date} and must not be used (ISO/IEC 17025 6.4.9)",
                    &[], vec![("equipment", json!(label)), ("date", day)]),
                _ => {}
            }
            if is_in(eq, "status", &["broken", "disposed"]) && status == "testing" {
                warn(
                    &mut warnings,
                    "{equipment} is marked broken or disposed",
                    &[],
                    vec![("equipment", json!(label))],
                );
            }
            checks.push(Value::Object(cal));
        }
    }
    record.insert("calibration_check".into(), Value::Array(checks));

    // Review and authorisation before release (7.8.1.1); changes after it need a new one (7.5.2)
    let had = !previous.is_empty();
    let mut changed = had
        && REVIEWED_FIELDS
            .iter()
            .any(|k| !same(previous.get(*k), record.get(*k)));
    if !changed && had && blank(record.get("raw")) && blank(previous.get("raw")) {
        // Results typed in by hand (no worksheet): the results themselves are what was reviewed.
        changed = !same(previous.get("results"), record.get("results"));
    }
    let was = truthy(&previous, "authorised");
    let me = text(record, "updated_by").to_lowercase();
    let has_results = !(blank(record.get("raw")) && blank(record.get("results")));
    if (!had && has_results) || changed {
        record.insert("results_entered_by".into(), json!(me));
    }
    if truthy(record, "authorised") {
        if was && changed {
            record.insert("authorised".into(), json!(false));
            record.insert("authorised_by".into(), json!(""));
            record.insert("authorised_at".into(), json!(""));
            warn(&mut warnings,
                "The results changed after they were authorised: review and authorise them again (ISO/IEC 17025 7.8.1.1)",
                &[], vec![]);
        } else if !was {
            if status != "done" {
                return Err(error("Mark the test done before authorising its results"));
            }
            if !AUTHORISERS.contains(&role_of(&me)?.as_str()) {
                return Err(error(
                    "Only laboratory staff, managers or administrators can authorise results",
                ));
            }
            if separation_on()? && me == text(record, "results_entered_by").to_lowercase() {
                return Err(error("The results must be authorised by someone other than the person who entered them"));
            }
            record.insert("authorised_by".into(), json!(me));
            record.insert("authorised_at".into(), json!(iso(today())));
        }
    } else {
        record.insert("authorised_by".into(), json!(""));
        record.insert("authorised_at".into(), json!(""));
    }
    let result_status = if status != "done" {
        "in_progress"
    } else if truthy(record, "authorised") {
        "authorised"
    } else {
        if lab_authorisation_mode()? == "require" && !(was && changed) {
            return Err(error(
                "The results must be reviewed and authorised before the test is marked done (ISO/IEC 17025 7.8.1.1)",
            ));
        }
        warn(
            &mut warnings,
            "Results are not yet reviewed and authorised (ISO/IEC 17025 7.8.1.1)",
            &[],
            vec![],
        );
        "awaiting"
    };
    record.insert("result_status".into(), json!(result_status));
    set_warnings(record, warnings);
    Ok(())
}

// --------------------------------------------------------------------------- sample receipt

pub fn compute_sample_receipt(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let received = date_of(record, "received_on");
    let me_key = (
        key(record.get("borehole_id")),
        key(record.get("sample_ref")),
    );
    let depth = num(record, "depth_top");
    for other in list("sample_receipts")? {
        if !eq_opt(other.get("id"), record.get("id"))
            && (key(other.get("borehole_id")), key(other.get("sample_ref"))) == me_key
            && (num(&other, "depth_top") - depth).abs() < 0.01
        {
            return Err(AppError::Conflict(
                "This sample already has a receipt".into(),
            ));
        }
    }
    let deviation = is(record, "condition", "deviation");
    if deviation && !truthy(record, "deviations") && !filled(record, "condition_note") {
        return Err(error("Describe the deviation found on receipt"));
    }
    if deviation {
        if !truthy(record, "customer_consulted_on") {
            warn(
                &mut warnings,
                "Consult the customer before testing and record the outcome (ISO/IEC 17025 7.4.3)",
                &[],
                vec![],
            );
        }
        if !truthy(record, "decision") {
            warn(&mut warnings,
                "Record the decision: test, test with a disclaimer in the report, do not test, or return",
                &[], vec![]);
        }
    } else if is(record, "decision", "test_with_disclaimer") {
        return Err(error(
            "A disclaimer is only needed for a sample received with deviations",
        ));
    }
    if !filled(record, "storage_location") && !truthy(record, "disposed_on") {
        warn(
            &mut warnings,
            "Record where the sample is stored (ISO/IEC 17025 7.4.1)",
            &[],
            vec![],
        );
    }

    let mut custody: Vec<Value> = match record.get("custody") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for row in custody.iter().filter_map(Value::as_object) {
        if let (Some(r), Some(dd)) = (received, date_of(row, "date")) {
            if dd < r {
                return Err(error(
                    "A chain of custody row is dated before the sample was received",
                ));
            }
        }
    }
    let sort_key = |v: &Value| match v.as_object() {
        Some(m) => (text(m, "date"), text(m, "time")),
        None => (String::new(), String::new()),
    };
    custody.sort_by_key(sort_key);
    let last = custody
        .last()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let holder = py::str_of(&or_value(
        &[last.get("to_person"), record.get("received_by")],
        json!(""),
    ));
    let location = py::str_of(&or_value(
        &[last.get("location"), record.get("storage_location")],
        json!(""),
    ));
    record.insert("custody".into(), Value::Array(custody));
    record.insert("current_holder".into(), json!(holder));
    record.insert("current_location".into(), json!(location));

    let disposed = date_of(record, "disposed_on");
    if let (Some(x), Some(r)) = (disposed, received) {
        if x < r {
            return Err(error("Disposed on is before received on"));
        }
    }
    if disposed.is_some() && !truthy(record, "disposal_method") {
        return Err(error("Choose how the sample was disposed of"));
    }
    let retain = date_of(record, "retain_until");
    let today = today();
    if let (Some(k), Some(r)) = (retain, received) {
        if k < r {
            return Err(error("Keep until is before received on"));
        }
    }
    if let Some(k) = retain.filter(|k| *k < today && disposed.is_none()) {
        warn(
            &mut warnings,
            "The retention period ended on {date}: dispose of or return the sample",
            &[],
            vec![("date", json!(iso(k)))],
        );
    }
    let days = received.map_or(Value::Null, |r| {
        json!((disposed.unwrap_or(today) - r).num_days() as f64)
    });
    record.insert("days_in_store".into(), days);
    let receipt_status = if disposed.is_some() {
        if is(record, "disposal_method", "returned") {
            "returned"
        } else {
            "disposed"
        }
    } else if deviation && !truthy(record, "decision") {
        "on_hold"
    } else {
        "in_store"
    };
    record.insert("receipt_status".into(), json!(receipt_status));
    set_warnings(record, warnings);
    Ok(())
}

// --------------------------------------------------------------------------- nonconformities

pub fn compute_nonconformity(record: &mut Record) -> AppResult<()> {
    let mut warnings = Vec::new();
    let found = date_of(record, "date");
    for (name, label) in [
        ("action_done_on", "Action done on"),
        ("closed_on", "Closed on"),
        ("resumed_on", "Work resumed on"),
        ("effectiveness_on", "Effectiveness checked on"),
    ] {
        if let (Some(f), Some(x)) = (found, date_of(record, name)) {
            if x < f {
                return Err(error(format!("{label} is before the date found")));
            }
        }
    }
    let today = today();
    let previous = previous("nonconformities", record)?;
    let ca_yes = is(record, "corrective_action_needed", "yes");
    let mut missing: Vec<&str> = Vec::new();
    if !filled(record, "impact") {
        missing.push(
            "Evaluate the significance and the impact on earlier results (ISO/IEC 17025 7.10.1 c)",
        );
    }
    if !truthy(record, "decision") {
        missing.push("Decide whether the nonconforming work is acceptable (7.10.1 d)");
    }
    if !truthy(record, "customer_action") {
        missing.push("Record whether the customer was notified or work recalled (7.10.1 e)");
    }
    if truthy(record, "work_halted")
        && !(truthy(record, "resumption_authorised_by") && truthy(record, "resumed_on"))
    {
        missing.push("Work is halted: record who authorised its resumption and when (7.10.1 f)");
    }
    if !truthy(record, "corrective_action_needed") {
        missing.push("Decide whether corrective action is needed (7.10.3)");
    } else if ca_yes {
        if !filled(record, "root_cause") {
            missing.push("Find and record the cause (8.7.1 b)");
        }
        if !filled(record, "corrective_action") {
            missing.push("Describe the corrective action (8.7.1 c)");
        } else if !truthy(record, "action_done_on") {
            if let Some(due) = date_of(record, "action_due").filter(|x| *x < today) {
                warn(
                    &mut warnings,
                    "The corrective action was due on {date}",
                    &[],
                    vec![("date", json!(iso(due)))],
                );
            }
        }
        if truthy(record, "action_done_on") && !is(record, "effective", "yes") {
            missing.push("Review whether the corrective action was effective (8.7.1 d)");
        }
    }
    let closing = truthy(record, "closed_on");
    if closing {
        if let Some(first) = missing.first() {
            return Err(error(format!("Before closing: {first}")));
        }
        let me = text(record, "updated_by").to_lowercase();
        if !truthy(&previous, "closed_on") {
            if !CLOSERS.contains(&role_of(&me)?.as_str()) {
                return Err(error(
                    "Only a manager or an administrator can close a nonconformity",
                ));
            }
            record.insert("closed_by".into(), json!(me));
        } else {
            record.insert(
                "closed_by".into(),
                or_value(&[previous.get("closed_by")], json!(me)),
            );
        }
    } else {
        record.insert("closed_by".into(), json!(""));
        for t in &missing {
            warn(&mut warnings, t, &[], vec![]);
        }
    }
    let stage = if closing {
        "closed"
    } else if ca_yes && truthy(record, "action_done_on") {
        "verification"
    } else if ca_yes && filled(record, "corrective_action") {
        "corrective_action"
    } else if filled(record, "correction") || truthy(record, "decision") {
        "correction"
    } else {
        "open"
    };
    record.insert("stage".into(), json!(stage));
    set_warnings(record, warnings);
    Ok(())
}

// --------------------------------------------------------------------------- overview

/// Laboratory figures for the operations overview.
pub fn lab_overview(
    tests: &[Record],
    ncrs: &[Record],
    receipts: &[Record],
    today: NaiveDate,
) -> Map<String, Value> {
    let open_ncr: Vec<&Record> = ncrs.iter().filter(|x| !truthy(x, "closed_on")).collect();
    let overdue_ca = open_ncr
        .iter()
        .filter(|x| {
            is(x, "corrective_action_needed", "yes")
                && !truthy(x, "action_done_on")
                && date_of(x, "action_due").is_some_and(|d| d < today)
        })
        .count();
    let retention_over = receipts
        .iter()
        .filter(|r| {
            !truthy(r, "disposed_on") && date_of(r, "retain_until").is_some_and(|d| d < today)
        })
        .count();
    let done = |t: &&Record| is(t, "status", "done");
    let issue = |t: &&Record| {
        rows(t, "calibration_check")
            .iter()
            .any(|c| is_in(c, "status", &["overdue", "failed", "not_calibrated"]))
    };
    let mut out = Map::new();
    out.insert(
        "tests_open".into(),
        json!(tests.iter().filter(|t| !done(t)).count()),
    );
    out.insert(
        "awaiting_authorisation".into(),
        json!(tests
            .iter()
            .filter(|t| done(t) && !truthy(t, "authorised"))
            .count()),
    );
    out.insert(
        "authorised".into(),
        json!(tests
            .iter()
            .filter(|t| done(t) && truthy(t, "authorised"))
            .count()),
    );
    out.insert(
        "calibration_issues".into(),
        json!(tests.iter().filter(issue).count()),
    );
    out.insert("nonconformities_open".into(), json!(open_ncr.len()));
    out.insert("corrective_actions_overdue".into(), json!(overdue_ca));
    out.insert(
        "samples_on_hold".into(),
        json!(receipts
            .iter()
            .filter(|r| is(r, "receipt_status", "on_hold"))
            .count()),
    );
    out.insert("samples_past_retention".into(), json!(retention_over));
    out
}

#[cfg(test)]
mod tests {
    //! Ports of the direct-call tests of `backend/tests/test_erp_lab.py`.

    use super::*;

    fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("date")
    }

    fn rec(value: Value) -> Record {
        match value {
            Value::Object(m) => m,
            _ => Record::new(),
        }
    }

    #[test]
    fn calibration_on_a_date() {
        let eq = rec(
            json!({"id": "e1", "code": "LB-01", "name": "Timbangan", "calibration_months": 12, "last_calibration": "2025-06-01"}),
        );
        let fail = rec(
            json!({"equipment_id": "e1", "type": "calibration", "status": "completed", "completed_date": "2026-07-01", "calibration_result": "fail"}),
        );
        let good = rec(
            json!({"equipment_id": "e1", "type": "calibration", "status": "completed", "completed_date": "2026-07-10", "calibration_result": "adjusted"}),
        );
        let status = |orders: &[Record], when: NaiveDate| {
            calibration_on(&eq, orders, when).expect("calibration")
        };
        // Calibrated 1 Jun 2025 + 12 months = due 1 Jun 2026.
        assert_eq!(status(&[], ymd(2026, 6, 1))["status"], json!("ok"));
        let late = status(&[], ymd(2026, 6, 2));
        assert_eq!(
            (late["status"].clone(), late["due"].clone()),
            (json!("overdue"), json!("2026-06-01"))
        );
        assert_eq!(
            status(std::slice::from_ref(&fail), ymd(2026, 7, 5))["status"],
            json!("failed")
        );
        let ok = status(&[fail.clone(), good], ymd(2026, 7, 15));
        assert_eq!(
            (ok["status"].clone(), ok["last"].clone(), ok["due"].clone()),
            (json!("ok"), json!("2026-07-10"), json!("2027-07-10"))
        );
        assert_eq!(
            status(&[], ymd(2025, 5, 1))["status"],
            json!("not_calibrated")
        );
        let mut none = eq.clone();
        none.insert("calibration_months".into(), Value::Null);
        assert_eq!(
            calibration_on(&none, &[], ymd(2026, 6, 2)).expect("calibration")["status"],
            json!("not_required")
        );
    }

    #[test]
    fn tests_since_last_good_calibration_before_a_failure() {
        // D-2 (1 Mar 2026) only: D-3 is before the good calibration of 1 Jun 2025, D-1 after the failure.
        let eq =
            rec(json!({"id": "e1", "calibration_months": 12, "last_calibration": "2025-06-01"}));
        let used = json!([{"equipment_id": "e1"}]);
        let tests: Vec<Record> = [("D-1", "2026-07-15"), ("D-2", "2026-03-01"), ("D-3", "2025-05-20")]
            .iter()
            .map(|(s, t)| rec(json!({"id": s, "sample_ref": s, "borehole_id": "BH-2", "tested": t, "equipment_used": used})))
            .collect();
        let failed = rec(
            json!({"id": "w1", "equipment_id": "e1", "type": "calibration", "status": "completed",
            "completed_date": "2026-07-01", "calibration_result": "fail"}),
        );
        let out = tests_since_of(&eq, &[failed], ymd(2026, 7, 1), Some(&json!("w1")), &tests)
            .expect("tests");
        assert_eq!(out.since, Some(ymd(2025, 6, 1)));
        assert_eq!(out.tests.len(), 1);
        assert_eq!(out.tests[0]["sample_ref"], json!("D-2"));
    }

    #[test]
    fn blank_and_same_ignore_empty_entries() {
        assert!(blank(Some(&json!({"a": null, "b": ["", false]}))));
        assert!(!blank(Some(&json!(0))));
        assert!(same(Some(&json!({})), Some(&json!({"a": null}))));
        assert!(same(
            Some(&json!({"ll": 40, "pl": 20})),
            Some(&json!({"pl": 20.0, "ll": 40, "x": ""}))
        ));
        assert!(!same(Some(&json!({"ll": 40})), Some(&json!({"ll": 42}))));
    }

    #[test]
    fn disclaimer_lists_the_deviations() {
        let r = rec(
            json!({"condition": "deviation", "decision": "test_with_disclaimer",
            "deviations": ["disturbed", "moisture_loss", "odd"], "condition_note": " basah "}),
        );
        assert_eq!(receipt_disclaimer(&r),
            "Sample received with deviations from the specified conditions (Sample disturbed, Moisture loss / dried out, odd; basah); the customer asked for testing. Results may be affected.");
        assert_eq!(
            receipt_disclaimer(&rec(json!({"condition": "as_specified"}))),
            ""
        );
    }

    #[test]
    fn laboratory_overview_counts() {
        let tests = vec![
            rec(json!({"status": "done", "calibration_check": [{"status": "failed"}]})),
            rec(json!({"status": "done", "authorised": true})),
            rec(json!({"status": "testing"})),
        ];
        let ncrs = vec![
            rec(json!({"corrective_action_needed": "yes", "action_due": "2026-10-05"})),
            rec(json!({"closed_on": "2026-10-01"})),
        ];
        let receipts = vec![rec(
            json!({"receipt_status": "on_hold", "retain_until": "2026-10-01"}),
        )];
        let out = lab_overview(&tests, &ncrs, &receipts, ymd(2026, 10, 26));
        assert_eq!(
            Value::Object(out),
            json!({"tests_open": 1, "awaiting_authorisation": 1, "authorised": 1,
            "calibration_issues": 1, "nonconformities_open": 1, "corrective_actions_overdue": 1,
            "samples_on_hold": 1, "samples_past_retention": 1})
        );
    }
}
