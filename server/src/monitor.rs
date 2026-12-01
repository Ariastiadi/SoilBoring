//! Monitoring instruments: piezometers (standpipe and vibrating wire), groundwater wells,
//! inclinometers, settlement plates and extensometers, with their readings as a time series (port
//! of `monitor.py`).
//!
//! [`compute_instrument`] is the compute hook of the `instruments` entity. On every save it sorts
//! the readings, works out the latest value, the change since the base reading, the rate per day
//! over the last interval and the alarm state against the alert and action levels, and stores a
//! calculation result (values, tables, charts, notes) the interface shows like a worksheet.
//!
//! Method after Dunnicliff (1993) Geotechnical Instrumentation for Monitoring Field Performance
//! (base readings, alert/action levels and rates), ISO 18674-1:2015 (general rules) and ASTM D6230
//! for the probe inclinometer: cumulative displacement is the sum of the incremental displacements
//! from the fixed bottom of the casing up to each depth, resultant = √(A² + B²).
//!
//! Pasting readings from a spreadsheet (day/month/year dates, spreadsheet serial dates, decimal
//! commas) is done in the browser before the record is saved; the server checks the saved values.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use serde_json::{json, Map, Value};

use crate::calcbase::{axis, chart, float, int, item, num, opt, rnd, s, series_xy, table, Calc};
use crate::erp_work::iso_date;
use crate::error::AppResult;
use crate::py;
use crate::records::Record;

pub const TYPES: [(&str, &str); 6] = [
    ("standpipe", "Standpipe piezometer"),
    ("vw_piezometer", "Vibrating wire piezometer"),
    ("gw_well", "Groundwater monitoring well"),
    ("inclinometer", "Inclinometer"),
    ("settlement_plate", "Settlement plate"),
    ("extensometer", "Extensometer"),
];
pub const ALARM_STATES: [(&str, &str); 4] = [
    ("no_data", "No readings"),
    ("normal", "Normal"),
    ("alert", "Alert"),
    ("action", "Action"),
];

fn default_unit(kind: &str) -> &'static str {
    match kind {
        "standpipe" | "gw_well" => "m",
        "vw_piezometer" => "kPa",
        "inclinometer" | "settlement_plate" | "extensometer" => "mm",
        _ => "",
    }
}

fn state_label(state: &str) -> &'static str {
    ALARM_STATES
        .iter()
        .find(|(k, _)| *k == state)
        .map_or("", |(_, l)| l)
}

/// `_day`: `date.fromisoformat(str(value or "")[:10])`, `None` when invalid.
fn day(value: Option<&Value>) -> Option<NaiveDate> {
    iso_date(&py::truncate(&py::str_or_empty(value), 10))
}

fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn state(metric: f64, alert: Option<f64>, action: Option<f64>, rising: bool) -> &'static str {
    let hit =
        |level: Option<f64>| level.is_some_and(|l| if rising { metric >= l } else { metric <= l });
    if hit(action) {
        "action"
    } else if hit(alert) {
        "alert"
    } else {
        "normal"
    }
}

fn level_notes(record: &Record, basis: &str) -> Vec<String> {
    let (alert, action) = (
        num(record.get("alert_level")),
        num(record.get("action_level")),
    );
    let mut notes = Vec::new();
    match (alert, action) {
        (None, None) => {
            notes.push("No alert or action level is set; the alarm state stays normal.".into())
        }
        (Some(al), Some(ac)) => {
            if basis == "below" && al < ac {
                notes.push("For a falling reading the alert level should be above the action level; check the levels.".into());
            } else if basis != "below" && al > ac {
                notes.push(
                    "The alert level should come before the action level; check the levels.".into(),
                );
            }
        }
        _ => {}
    }
    if basis == "change" && (alert.is_some_and(|a| a < 0.0) || action.is_some_and(|a| a < 0.0)) {
        notes.push("Levels on the change since the base reading are magnitudes; enter them as positive numbers.".into());
    }
    notes
}

fn threshold_lines(
    x0: f64,
    x1: f64,
    alert: Option<f64>,
    action: Option<f64>,
    both_signs: bool,
) -> Vec<Value> {
    let mut out = Vec::new();
    for (name, level) in [("Alert level", alert), ("Action level", action)] {
        let Some(level) = level else { continue };
        out.push(series_xy(name, &[(x0, level), (x1, level)], "line", true));
        if both_signs && level != 0.0 {
            out.push(series_xy(name, &[(x0, -level), (x1, -level)], "line", true));
        }
    }
    out
}

fn clear(record: &mut Record) {
    for key in [
        "latest_date",
        "latest_value",
        "change",
        "rate_per_day",
        "max_change",
    ] {
        record.insert(key.into(), Value::Null);
    }
    record.insert("reading_count".into(), json!(0));
    record.insert("alarm_state".into(), json!("no_data"));
}

fn no_results(record: &mut Record) {
    record.insert("results".into(), Value::Object(Map::new()));
    record.insert("summary".into(), json!(""));
}

fn store_results(record: &mut Record, calc: &Calc) {
    let results = calc.to_value();
    let summary = py::truncate(
        &py::str_of(results.get("summary").unwrap_or(&Value::Null)),
        300,
    );
    record.insert("results".into(), results);
    record.insert("summary".into(), json!(summary));
}

/// Compute hook of instruments.
pub fn compute_instrument(record: &mut Record) -> AppResult<()> {
    let kind = py::str_or_empty(record.get("type"));
    clear(record);
    if kind == "inclinometer" {
        inclinometer(record);
    } else {
        series_instrument(record);
    }
    Ok(())
}

// --------------------------------------------------------------------------- one value per reading

fn days_since(d: NaiveDate, base: NaiveDate) -> i64 {
    (d - base).num_days()
}

/// Piezometers, wells, settlement plates and extensometers: one value per reading.
fn series_instrument(record: &mut Record) {
    let kind = py::str_or_empty(record.get("type"));
    let unit = match record.get("unit") {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => default_unit(&kind).to_string(),
    };
    let mut rows: Vec<Map<String, Value>> = match record.get("readings") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_object)
            .filter(|r| day(r.get("date")).is_some() && num(r.get("value")).is_some())
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let date_str = |r: &Map<String, Value>| py::str_of(r.get("date").unwrap_or(&Value::Null));
    rows.sort_by_key(date_str);
    record.insert(
        "readings".into(),
        Value::Array(rows.iter().cloned().map(Value::Object).collect()),
    );
    record.insert("reading_count".into(), json!(rows.len()));
    let basis = match record.get("alarm_on") {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => "change".to_string(),
    };
    let basis = basis.as_str();
    let (alert, action) = (
        num(record.get("alert_level")),
        num(record.get("action_level")),
    );
    let rate_alert = num(record.get("rate_alert"));
    let mut notes = level_notes(record, basis);
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        no_results(record);
        return;
    };
    let value_of = |r: &Map<String, Value>| num(r.get("value")).unwrap_or(0.0);
    let base_day = day(record.get("base_date"))
        .or_else(|| day(first.get("date")))
        .unwrap_or_default();
    let base = match num(record.get("base_value")) {
        Some(b) => b,
        None => {
            notes.push("No base reading entered: the first reading is the base.".into());
            value_of(first)
        }
    };
    if let Some(install) = day(record.get("install_date")) {
        if rows
            .iter()
            .any(|r| day(r.get("date")).unwrap_or(install) < install)
        {
            notes.push(
                "Some readings are dated before the installation date; check the dates.".into(),
            );
        }
    }
    let dates: Vec<String> = rows.iter().map(date_str).collect();
    if dates.iter().collect::<HashSet<_>>().len() < dates.len() {
        notes.push(
            "More than one reading on the same date; the rate uses the last reading of each date."
                .into(),
        );
    }
    let elevation = num(record.get("elevation"));
    let as_depth = py::truthy_opt(record.get("reading_is_depth")) && elevation.is_some();
    let rising = basis != "below";
    let mut table_rows: Vec<Vec<Value>> = Vec::new();
    let mut pts: Vec<(f64, f64)> = Vec::new();
    let mut change_pts: Vec<(f64, f64)> = Vec::new();
    let (mut first_alert, mut first_action): (Option<String>, Option<String>) = (None, None);
    let mut by_day: BTreeMap<String, f64> = BTreeMap::new();
    for r in &rows {
        let v = value_of(r);
        let d = day(r.get("date")).unwrap_or(base_day);
        let days = days_since(d, base_day);
        let change = v - base;
        let metric = if basis == "change" { change.abs() } else { v };
        let st = state(metric, alert, action, rising);
        if matches!(st, "alert" | "action") && first_alert.is_none() {
            first_alert = Some(date_str(r));
        }
        if st == "action" && first_action.is_none() {
            first_action = Some(date_str(r));
        }
        let mut line = vec![
            s(date_str(r)),
            int(days),
            float(v),
            opt(rnd(Some(change), 5)),
        ];
        if as_depth {
            line.push(opt(elevation.and_then(|e| rnd(Some(e - v), 5))));
        }
        line.push(s(state_label(st)));
        line.push(s(py::str_or_empty(r.get("note"))));
        table_rows.push(line);
        pts.push((days as f64, v));
        change_pts.push((days as f64, change));
        by_day.insert(date_str(r), v);
    }
    let mut rate = None;
    if by_day.len() >= 2 {
        let mut it = by_day.iter().rev();
        if let (Some((k1, v1)), Some((k0, v0))) = (it.next(), it.next()) {
            if let (Some(d1), Some(d0)) = (day(Some(&json!(k1))), day(Some(&json!(k0)))) {
                let span = (d1 - d0).num_days();
                if span > 0 {
                    rate = Some((v1 - v0) / span as f64);
                }
            }
        }
    }
    let latest = value_of(last);
    let change = latest - base;
    let metric = if basis == "change" {
        change.abs()
    } else {
        latest
    };
    let mut alarm = state(metric, alert, action, rising);
    if let (Some(limit), Some(r)) = (rate_alert, rate) {
        if r.abs() >= limit && alarm == "normal" {
            alarm = "alert";
            notes.push("The rate over the last interval reached the alert rate.".into());
        }
    }
    let max_change = rnd(
        Some(
            change_pts
                .iter()
                .map(|(_, c)| c.abs())
                .fold(f64::NEG_INFINITY, f64::max),
        ),
        5,
    );
    let latest_date = date_str(last);
    record.insert("latest_date".into(), json!(latest_date));
    record.insert("latest_value".into(), opt(rnd(Some(latest), 6)));
    record.insert("change".into(), opt(rnd(Some(change), 5)));
    record.insert("rate_per_day".into(), opt(rnd(rate, 4)));
    record.insert("max_change".into(), opt(max_change));
    record.insert("alarm_state".into(), json!(alarm));
    let x1 = pts.iter().map(|p| p.0).fold(1.0, f64::max);
    let x0 = pts.iter().map(|p| p.0).fold(0.0, f64::min);
    let x_axis = || axis("Days since the base reading", false, false);
    let mut reading_series = vec![series_xy("Reading", &pts, "both", false)];
    if basis != "change" {
        reading_series.extend(threshold_lines(x0, x1, alert, action, false));
    }
    let mut charts = vec![chart(
        "Reading against time",
        x_axis(),
        axis("Reading", false, false),
        reading_series,
    )];
    if basis == "change" {
        let mut data = vec![series_xy("Change", &change_pts, "both", false)];
        data.extend(threshold_lines(x0, x1, alert, action, true));
        charts.push(chart(
            "Change since the base reading",
            x_axis(),
            axis("Change since the base reading", false, false),
            data,
        ));
    }
    if as_depth {
        let e = elevation.unwrap_or(0.0);
        let level: Vec<(f64, f64)> = pts.iter().map(|(x, y)| (*x, e - y)).collect();
        charts.push(chart(
            "Water level against time",
            x_axis(),
            axis("Water level (mRL)", false, false),
            vec![series_xy("Water level", &level, "both", false)],
        ));
    }
    let mut columns = vec!["Date", "Day", "Reading", "Change"];
    if as_depth {
        columns.push("Water level (mRL)");
    }
    columns.extend(["Alarm", "Note"]);
    let rate_unit = if unit.is_empty() {
        "per day".to_string()
    } else {
        format!("{unit}/day")
    };
    let mut values = vec![
        item("Latest reading", opt(rnd(Some(latest), 6)), unit.clone()),
        item("Latest reading on", s(latest_date.clone()), ""),
        item("Base reading", opt(rnd(Some(base), 6)), unit.clone()),
        item("Base date", s(iso(base_day)), ""),
        item(
            "Change since the base reading",
            opt(rnd(Some(change), 5)),
            unit.clone(),
        ),
        item(
            "Rate over the last interval",
            opt(rnd(rate, 4)),
            rate_unit.clone(),
        ),
        item("Largest change", opt(max_change), unit.clone()),
        item("Readings", int(rows.len() as i64), ""),
        item("Alarm state", s(state_label(alarm)), ""),
    ];
    if let (true, Some(e)) = (as_depth, elevation) {
        values.insert(1, item("Water level", opt(rnd(Some(e - latest), 5)), "mRL"));
    }
    if let Some(d) = first_alert {
        values.push(item("Alert level first reached on", s(d), ""));
    }
    if let Some(d) = first_action {
        values.push(item("Action level first reached on", s(d), ""));
    }
    notes.push("Change = reading − base reading; rate = change between the last two reading dates / days between them.".into());
    notes.push(match basis {
        "change" => "The alarm compares the size of the change since the base reading with the alert and action levels.",
        "above" => "The alarm is raised when the reading rises to the alert or action level.",
        _ => "The alarm is raised when the reading falls to the alert or action level.",
    }.into());
    table_rows.reverse();
    let calc = Calc {
        summary: vec![
            item("Latest reading", opt(rnd(Some(latest), 6)), unit.clone()),
            item("Change", opt(rnd(Some(change), 5)), unit.clone()),
            item("Rate per day", opt(rnd(rate, 4)), rate_unit),
        ],
        values,
        tables: vec![table(
            "Readings",
            &columns,
            table_rows,
            Some(&["Date", "Reading", "Change", "Alarm"]),
            Some("Note"),
        )],
        charts,
        notes,
        method: "Time series against the base reading with alert and action levels (Dunnicliff 1993; ISO 18674-1)".into(),
        lab: None,
    };
    store_results(record, &calc);
}

// --------------------------------------------------------------------------- inclinometer

/// One reading of a survey: `(depth, (A, B))`.
type Survey = (f64, (f64, f64));

/// One survey: `(depth, cumulative A, cumulative B)` from the top down.
pub type Profile = Vec<(f64, f64, f64)>;

/// `{date: profile}` in date order. Incremental values are summed from the bottom (fixed toe of the
/// casing) upwards.
pub fn incline_profiles(rows: &[Map<String, Value>], incremental: bool) -> Vec<(String, Profile)> {
    let mut surveys: BTreeMap<String, Vec<Survey>> = BTreeMap::new();
    for r in rows {
        let d = py::truncate(&py::str_or_empty(r.get("date")), 10);
        let z = num(r.get("depth"));
        let Some(z) = z.filter(|_| iso_date(&d).is_some()) else {
            continue;
        };
        let ab = (
            num(r.get("a")).unwrap_or(0.0),
            num(r.get("b")).unwrap_or(0.0),
        );
        let survey = surveys.entry(d).or_default();
        match survey.iter_mut().find(|(depth, _)| *depth == z) {
            Some(slot) => slot.1 = ab,
            None => survey.push((z, ab)),
        }
    }
    let mut out = Vec::new();
    for (d, survey) in surveys {
        let mut depths = survey;
        // Bottom first (sorted descending, stable like Python's reverse sort of the keys).
        depths.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut prof: Profile = Vec::new();
        let (mut ca, mut cb) = (0.0, 0.0);
        for (z, (a, b)) in depths {
            if incremental {
                ca += a;
                cb += b;
                prof.push((z, ca, cb));
            } else {
                prof.push((z, a, b));
            }
        }
        prof.sort_by(|x, y| {
            x.0.partial_cmp(&y.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal))
                .then(x.2.partial_cmp(&y.2).unwrap_or(std::cmp::Ordering::Equal))
        });
        out.push((d, prof));
    }
    out
}

fn inclinometer(record: &mut Record) {
    let mut rows: Vec<Map<String, Value>> = match record.get("profile") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).cloned().collect(),
        _ => Vec::new(),
    };
    rows.sort_by(|a, b| {
        py::str_or_empty(a.get("date"))
            .cmp(&py::str_or_empty(b.get("date")))
            .then_with(|| {
                num(a.get("depth"))
                    .unwrap_or(0.0)
                    .partial_cmp(&num(b.get("depth")).unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    record.insert(
        "profile".into(),
        Value::Array(rows.iter().cloned().map(Value::Object).collect()),
    );
    let incremental = record.get("incl_input").and_then(Value::as_str) == Some("incremental")
        && py::truthy_opt(record.get("incl_input"));
    let profiles = incline_profiles(&rows, incremental);
    record.insert("reading_count".into(), json!(profiles.len()));
    let (alert, action) = (
        num(record.get("alert_level")),
        num(record.get("action_level")),
    );
    let rate_alert = num(record.get("rate_alert"));
    let mut notes = level_notes(record, "change");
    let Some(base_day) = profiles.first().and_then(|(d, _)| iso_date(d)) else {
        no_results(record);
        return;
    };
    let mut survey_rows: Vec<Vec<Value>> = Vec::new();
    let mut max_pts: Vec<(f64, f64)> = Vec::new();
    let mut maxima: Vec<(f64, f64)> = Vec::new();
    for (d, prof) in &profiles {
        let mut best: Option<(f64, f64)> = None; // (z, resultant)
        for (z, a, b) in prof {
            let r = a.hypot(*b);
            if best.is_none_or(|(_, m)| r > m) {
                best = Some((*z, r));
            }
        }
        let (z_max, r_max) = best.unwrap_or((0.0, 0.0));
        maxima.push((r_max, z_max));
        let days = iso_date(d).map_or(0, |dd| days_since(dd, base_day));
        max_pts.push((days as f64, r_max));
        let st = state(r_max, alert, action, true);
        survey_rows.push(vec![
            s(d.clone()),
            int(days),
            opt(rnd(Some(r_max), 4)),
            opt(rnd(Some(z_max), 4)),
            s(state_label(st)),
        ]);
    }
    let count = profiles.len();
    let (latest, latest_prof) = &profiles[count - 1];
    let mut rate = None;
    if count >= 2 {
        let (prev, prev_prof) = &profiles[count - 2];
        if let (Some(d1), Some(d0)) = (iso_date(latest), iso_date(prev)) {
            let span = (d1 - d0).num_days();
            let moves: Vec<f64> = latest_prof
                .iter()
                .filter_map(|(z, a, b)| {
                    prev_prof
                        .iter()
                        .find(|(pz, _, _)| pz == z)
                        .map(|(_, pa, pb)| (a - pa).hypot(b - pb))
                })
                .collect();
            if span > 0 && !moves.is_empty() {
                let largest = moves.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                rate = Some(largest / span as f64);
            }
        }
    }
    let (r_max, z_max) = maxima[count - 1];
    let mut alarm = state(r_max, alert, action, true);
    if let (Some(limit), Some(r)) = (rate_alert, rate) {
        if r >= limit && alarm == "normal" {
            alarm = "alert";
            notes.push("The rate over the last interval reached the alert rate.".into());
        }
    }
    let largest = maxima.iter().map(|m| m.0).fold(f64::NEG_INFINITY, f64::max);
    record.insert("latest_date".into(), json!(latest));
    record.insert("latest_value".into(), opt(rnd(Some(r_max), 4)));
    record.insert("change".into(), opt(rnd(Some(r_max), 4)));
    record.insert("rate_per_day".into(), opt(rnd(rate, 4)));
    record.insert("max_change".into(), opt(rnd(Some(largest), 4)));
    record.insert("alarm_state".into(), json!(alarm));
    let shown = &profiles[count.saturating_sub(4)..];
    let profile_series = |pick: fn(&(f64, f64, f64)) -> (f64, f64)| -> Vec<Value> {
        shown
            .iter()
            .map(|(d, prof)| {
                let pts: Vec<(f64, f64)> = prof.iter().map(pick).collect();
                series_xy(d, &pts, "line", false)
            })
            .collect()
    };
    let x0 = max_pts[0].0.min(0.0);
    let x1 = max_pts[max_pts.len() - 1].0.max(1.0);
    let mut largest_series = vec![series_xy("Largest resultant", &max_pts, "both", false)];
    largest_series.extend(threshold_lines(x0, x1, alert, action, false));
    let charts = vec![
        chart(
            "Cumulative displacement A against depth",
            axis("Displacement A (mm)", false, false),
            axis("Depth (m)", false, true),
            profile_series(|(z, a, _)| (*a, *z)),
        ),
        chart(
            "Cumulative displacement B against depth",
            axis("Displacement B (mm)", false, false),
            axis("Depth (m)", false, true),
            profile_series(|(z, _, b)| (*b, *z)),
        ),
        chart(
            "Largest displacement against time",
            axis("Days since the base reading", false, false),
            axis("Resultant displacement (mm)", false, false),
            largest_series,
        ),
    ];
    notes.push("Displacements are relative to the base (first) survey; A is the direction of the A0 groove, B is 90° clockwise from A.".into());
    if incremental {
        notes.push("Incremental displacements are summed from the bottom of the casing, which is taken as fixed.".into());
    }
    notes.push(
        "Resultant = √(A² + B²); the alarm uses the largest resultant of the latest survey.".into(),
    );
    let values = vec![
        item("Latest survey", s(latest.clone()), ""),
        item(
            "Largest resultant displacement",
            opt(rnd(Some(r_max), 4)),
            "mm",
        ),
        item("At depth", opt(rnd(Some(z_max), 4)), "m"),
        item("Rate over the last interval", opt(rnd(rate, 4)), "mm/day"),
        item("Surveys", int(count as i64), ""),
        item("Alarm state", s(state_label(alarm)), ""),
    ];
    let latest_rows: Vec<Vec<Value>> = latest_prof
        .iter()
        .map(|(z, a, b)| {
            vec![
                opt(rnd(Some(*z), 4)),
                opt(rnd(Some(*a), 4)),
                opt(rnd(Some(*b), 4)),
                opt(rnd(Some(a.hypot(*b)), 4)),
            ]
        })
        .collect();
    survey_rows.reverse();
    let calc = Calc {
        summary: vec![
            item("Largest displacement", opt(rnd(Some(r_max), 4)), "mm"),
            item("At depth", opt(rnd(Some(z_max), 4)), "m"),
            item("Rate per day", opt(rnd(rate, 4)), "mm/day"),
        ],
        values,
        tables: vec![
            table(
                "Surveys",
                &[
                    "Date",
                    "Day",
                    "Largest resultant (mm)",
                    "At depth (m)",
                    "Alarm",
                ],
                survey_rows,
                None,
                None,
            ),
            table(
                "Latest survey",
                &[
                    "Depth (m)",
                    "Cumulative A (mm)",
                    "Cumulative B (mm)",
                    "Resultant (mm)",
                ],
                latest_rows,
                None,
                None,
            ),
        ],
        charts,
        notes,
        method: "Probe inclinometer cumulative displacement (ASTM D6230; Dunnicliff 1993)".into(),
        lab: None,
    };
    store_results(record, &calc);
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
mod tests;
