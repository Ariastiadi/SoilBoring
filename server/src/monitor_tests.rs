//! Ports of the monitoring tests of `backend/tests/test_field_qc.py` that call `monitor` directly.

use super::*;

fn rec(v: Value) -> Record {
    match v {
        Value::Object(m) => m,
        _ => Record::new(),
    }
}

fn val<'a>(results: &'a Value, label: &str) -> &'a Value {
    results["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["label"] == label)
        .map(|v| &v["value"])
        .unwrap_or_else(|| panic!("{label}"))
}

fn approx(v: &Value, want: f64) -> bool {
    (v.as_f64().unwrap() - want).abs() <= 1e-6 * want.abs().max(1.0)
}

fn push_reading(rec: &mut Record, date: &str, value: f64) {
    if let Some(Value::Array(r)) = rec.get_mut("readings") {
        r.push(json!({"date": date, "value": value}));
    }
}

#[test]
fn piezometer_series_alarm_and_rate() {
    let mut r = rec(
        json!({"type": "standpipe", "unit": "m", "elevation": 25.0, "reading_is_depth": true,
        "alarm_on": "below", "alert_level": 2.0, "action_level": 1.5,
        "readings": [{"date": "2026-10-10", "value": 2.4}, {"date": "2026-10-01", "value": 3.0},
                     {"date": "2026-10-05", "value": 2.8}]}),
    );
    compute_instrument(&mut r).unwrap();
    // sorted: 3.0 (base), 2.8, 2.4; last interval 2.8 → 2.4 over 5 days = −0.08 m/day
    let dates: Vec<&str> = r["readings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["date"].as_str().unwrap())
        .collect();
    assert_eq!(dates, ["2026-10-01", "2026-10-05", "2026-10-10"]);
    assert_eq!(r["latest_value"], json!(2.4));
    assert!(approx(&r["change"], -0.6));
    assert!(approx(&r["rate_per_day"], -0.08));
    assert_eq!(r["alarm_state"], "normal");
    assert!(approx(val(&r["results"], "Water level"), 22.6));
    assert_eq!(r["reading_count"], json!(3));
    push_reading(&mut r, "2026-10-12", 1.9);
    compute_instrument(&mut r).unwrap();
    assert_eq!(r["alarm_state"], "alert");
    push_reading(&mut r, "2026-10-13", 1.5);
    compute_instrument(&mut r).unwrap();
    assert_eq!(r["alarm_state"], "action");
    assert_eq!(
        val(&r["results"], "Alert level first reached on"),
        "2026-10-12"
    );
    assert_eq!(
        val(&r["results"], "Action level first reached on"),
        "2026-10-13"
    );
    // The table is newest first with the water level column.
    let table = &r["results"]["tables"][0];
    assert_eq!(table["columns"][4], "Water level (mRL)");
    assert_eq!(table["rows"][0][0], "2026-10-13");
    assert_eq!(table["rows"][0][1], json!(12));
}

#[test]
fn settlement_change_basis_and_rate_alert() {
    let mut r = rec(
        json!({"type": "settlement_plate", "base_value": 0, "alert_level": 50,
        "action_level": 100, "rate_alert": 5,
        "readings": [{"date": "2026-09-01", "value": 0}, {"date": "2026-09-11", "value": 20},
                     {"date": "2026-09-13", "value": 32}]}),
    );
    compute_instrument(&mut r).unwrap();
    // change 32 mm < 50 alert, but rate (32 − 20) / 2 = 6 mm/day ≥ 5 → alert
    assert_eq!(r["change"], json!(32.0));
    assert_eq!(r["rate_per_day"], json!(6.0));
    assert_eq!(r["alarm_state"], "alert");
    assert_eq!(r["results"]["charts"].as_array().unwrap().len(), 2);
    assert!(r["summary"]
        .as_str()
        .unwrap()
        .starts_with("Latest reading = 32 mm; Change = 32 mm; Rate per day = 6 mm/day"));
    let mut empty = rec(json!({"type": "extensometer", "readings": []}));
    compute_instrument(&mut empty).unwrap();
    assert_eq!(empty["alarm_state"], "no_data");
    assert_eq!(empty["results"], json!({}));
    assert_eq!(empty["reading_count"], json!(0));
}

#[test]
fn inclinometer_incremental_profile() {
    // Two surveys, increments 1 mm at each of 3 depths (A) → cumulative at the top 3 mm; B 4 mm at the top only.
    let mut rows: Vec<Value> = [0.5, 1.0, 1.5]
        .iter()
        .map(|z| json!({"date": "2026-10-01", "depth": z, "a": 0, "b": 0}))
        .collect();
    rows.extend([
        json!({"date": "2026-10-11", "depth": 1.5, "a": 1, "b": 0}),
        json!({"date": "2026-10-11", "depth": 1.0, "a": 1, "b": 0}),
        json!({"date": "2026-10-11", "depth": 0.5, "a": 1, "b": 4}),
    ]);
    let mut r = rec(
        json!({"type": "inclinometer", "incl_input": "incremental", "alert_level": 4,
                           "action_level": 10, "profile": rows.clone()}),
    );
    compute_instrument(&mut r).unwrap();
    let maps: Vec<Map<String, Value>> = rows
        .iter()
        .map(|v| v.as_object().unwrap().clone())
        .collect();
    let profiles = incline_profiles(&maps, true);
    let (_, prof) = profiles.iter().find(|(d, _)| d == "2026-10-11").unwrap();
    assert_eq!(
        prof,
        &vec![(0.5, 3.0, 4.0), (1.0, 2.0, 0.0), (1.5, 1.0, 0.0)]
    );
    // top resultant √(3² + 4²) = 5 mm at 0.5 m, over 10 days → 0.5 mm/day; 5 ≥ 4 → alert
    assert_eq!(r["latest_value"], json!(5.0));
    assert_eq!(r["rate_per_day"], json!(0.5));
    assert_eq!(r["alarm_state"], "alert");
    assert_eq!(val(&r["results"], "At depth"), &json!(0.5));
    assert_eq!(r["reading_count"], json!(2));
    // The profile rows are stored sorted by date and depth.
    assert_eq!(r["profile"][3]["depth"], json!(0.5));
}

#[test]
fn level_notes_and_cumulative_input() {
    let r = rec(json!({"alert_level": 10, "action_level": 5}));
    assert_eq!(
        level_notes(&r, "above"),
        ["The alert level should come before the action level; check the levels."]
    );
    let r = rec(json!({"alert_level": -1}));
    assert_eq!(
        level_notes(&r, "change"),
        ["Levels on the change since the base reading are magnitudes; enter them as positive numbers."]
    );
    let rows: Vec<Map<String, Value>> = [
        json!({"date": "2026-10-01", "depth": 1.0, "a": 2, "b": 1}),
        json!({"date": "2026-10-01", "depth": 1.0, "a": 3}),
        json!({"date": "bad", "depth": 2.0, "a": 3}),
    ]
    .iter()
    .map(|v| v.as_object().unwrap().clone())
    .collect();
    let p = incline_profiles(&rows, false);
    assert_eq!(p, vec![("2026-10-01".to_string(), vec![(1.0, 3.0, 0.0)])]);
}
