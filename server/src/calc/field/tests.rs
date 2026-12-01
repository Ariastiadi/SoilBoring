//! Port of backend/tests/test_calc_field.py (the calculation parts): calculations checked
//! against the template examples and hand calculations.

use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use super::*;
use crate::calcbase::Data;

pub(crate) fn d(v: Value) -> Data {
    v.as_object().cloned().unwrap_or_default()
}

fn fixture_cases() -> &'static Vec<Value> {
    static CASES: OnceLock<Vec<Value>> = OnceLock::new();
    CASES.get_or_init(|| {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/calc_cases.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture");
        let doc: Value = serde_json::from_str(&text).expect("fixture JSON");
        doc["cases"].as_array().cloned().unwrap_or_default()
    })
}

/// A worksheet example as the API cleans it (from the fixture written by diff_calc.py).
pub(crate) fn example(key: &str) -> Data {
    let name = format!("example {key} cleaned");
    let case = fixture_cases()
        .iter()
        .find(|c| c["name"] == name.as_str())
        .expect("example in fixture");
    d(case["input"].clone())
}

/// All cleaned examples: (sheet key, Python function name, data).
pub(crate) fn examples() -> Vec<(String, String, Data)> {
    fixture_cases()
        .iter()
        .filter_map(|c| {
            let name = c["name"].as_str()?;
            let key = name.strip_prefix("example ")?.strip_suffix(" cleaned")?;
            Some((
                key.to_string(),
                c["fn"].as_str()?.to_string(),
                d(c["input"].clone()),
            ))
        })
        .collect()
}

pub(crate) fn close(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    (a - b).abs() <= abs.max(rel * b.abs())
}

pub(crate) fn cl(a: &Value, b: f64) -> bool {
    a.as_f64().is_some_and(|a| close(a, b, 1e-3, 1e-9))
}

pub(crate) fn f(v: &Value) -> f64 {
    match v {
        Value::String(s) => s.parse().unwrap_or(f64::NAN),
        other => other.as_f64().unwrap_or(f64::NAN),
    }
}

pub(crate) fn val<'a>(out: &'a Value, label: &str) -> &'a Value {
    out["values"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["label"] == label))
        .map(|v| &v["value"])
        .unwrap_or_else(|| panic!("no value {label}"))
}

pub(crate) fn val_u<'a>(out: &'a Value, label: &str, unit: &str) -> &'a Value {
    out["values"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["label"] == label && v["unit"] == unit))
        .map(|v| &v["value"])
        .unwrap_or_else(|| panic!("no value {label} {unit}"))
}

pub(crate) fn rows_of(out: &Value, title: &str) -> Vec<Map<String, Value>> {
    let tb = out["tables"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["title"] == title))
        .unwrap_or_else(|| panic!("no table {title}"));
    let cols: Vec<String> = tb["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    tb["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            cols.iter()
                .cloned()
                .zip(r.as_array().unwrap().iter().cloned())
                .collect()
        })
        .collect()
}

fn with(base: &Data, extra: Value) -> Data {
    let mut out = base.clone();
    out.extend(d(extra));
    out
}

// --------------------------------------------------------------------------- catalogue

#[test]
fn examples_calculate() {
    let reg: std::collections::HashMap<&str, crate::calcbase::CalcFn> =
        registry().into_iter().collect();
    let mut count = 0;
    for (key, name, data) in examples() {
        let Some(calc) = reg.get(name.as_str()) else {
            continue;
        };
        let out = calc(&data).unwrap_or_else(|e| panic!("{key}: {}", e.0));
        assert!(!out["summary"].as_str().unwrap().is_empty(), "{key}");
        count += 1;
    }
    assert!(count >= 13);
}

// --------------------------------------------------------------------------- general

#[test]
fn coordinate_table_total_depth_and_conversion() {
    let out = coordinates(&example("coordinates")).unwrap();
    assert_eq!(f(val(&out, "Total planned depth")), 470.0);
    assert_eq!(val(&out, "Points"), &json!(10));
    let out = coordinates(&d(json!({"zone": 48, "hemisphere": "S", "points": [
        {"point": "BH-01", "easting": 716358.179, "northing": 9322876.989},
        {"point": "LL", "latitude": -6.122348019, "longitude": 106.9550619}]})))
    .unwrap();
    let r = rows_of(&out, "Coordinates");
    assert!(close(f(&r[0]["Latitude (°)"]), -6.122348019, 1e-3, 2e-7));
    assert!(close(f(&r[0]["Longitude (°)"]), 106.9550619, 1e-3, 2e-7));
    assert!((f(&r[1]["Easting (m)"]) - 716358.179).abs() < 0.05);
    assert!((f(&r[1]["Northing (m)"]) - 9322876.989).abs() < 0.05);
    assert!(coordinates(&d(json!({"zone": 48, "points": [{"point": "X", "easting": 7162417.326, "northing": 9322876.0}]}))).is_err());
    assert!(coordinates(&d(
        json!({"points": [{"point": "X", "easting": 716358.0, "northing": 9322876.0}]})
    ))
    .is_err());
}

#[test]
fn work_instruction_totals() {
    let out = work_instruction(&example("work_instruction")).unwrap();
    assert_eq!(val(&out, "Points"), &json!(13));
    assert_eq!(f(val(&out, "Total planned depth")), 380.0);
}

#[test]
fn daily_report_progress() {
    let data = d(json!({"drilling": [
        {"borehole": "DB-1", "plan_depth": 50, "prev_depth": 43, "today_depth": 7.45, "prev_spt": 21, "today_spt": 4},
        {"borehole": "DB-2", "plan_depth": 50, "prev_depth": 44.45, "today_depth": 5.67, "prev_spt": 22, "today_spt": 3}]}));
    let r = rows_of(&daily_report(&data).unwrap(), "Drilling progress");
    assert!(cl(&r[0]["Cumulative depth (m)"], 50.45) && cl(&r[0]["Progress (%)"], 100.9));
    assert_eq!(f(&r[0]["SPT cumulative"]), 25.0);
    assert!(
        cl(&r[1]["Progress (%)"], 100.24)
            && r[2]["Borehole"] == "Total"
            && cl(&r[2]["Today (m)"], 13.12)
    );
    let out = daily_report(&example("daily_report")).unwrap();
    assert_eq!(f(val(&out, "Manpower")), 8.0);
    let progress: Vec<f64> = rows_of(&out, "Work summary")
        .iter()
        .map(|x| f(&x["Progress (%)"]))
        .collect();
    let want = [80.0, 50.0, 100.0, 100.0, 0.0, 0.0, 100.0, 100.0, 6.25];
    assert_eq!(progress.len(), want.len());
    for (a, b) in progress.iter().zip(want) {
        assert!(close(*a, b, 1e-6, 1e-12));
    }
}

#[test]
fn hse_rates_without_double_count() {
    let out = hse_report(&example("hse_report")).unwrap();
    assert_eq!(f(val(&out, "Man-hours today")), 70.0);
    assert_eq!(f(val(&out, "Project man-hours")), 2640.0);
    assert_eq!(f(val(&out, "LTIFR")), 0.0);
    let data = d(
        json!({"manhours": [{"position": "Driller", "nw_manpower": 4, "nw_hours": 10, "ot_manpower": 2, "ot_hours": 2}],
        "previous_manhours": 99956,
        "lagging": [{"item": "lwdc", "today": 0, "previous": 1}, {"item": "mtc", "today": 1, "previous": 0},
                    {"item": "near_miss", "today": 3, "previous": 4}]}),
    );
    let out = hse_report(&data).unwrap();
    assert_eq!(f(val(&out, "Man-hours today")), 44.0);
    assert_eq!(f(val(&out, "Project man-hours")), 100000.0);
    assert_eq!(f(val(&out, "Lost time injuries (LTI)")), 1.0);
    assert_eq!(f(val(&out, "Recordable cases")), 2.0);
    assert!(cl(val(&out, "LTIFR"), 2.0) && cl(val(&out, "TRIR"), 4.0));
    assert!(cl(
        val(
            &hse_report(&with(&data, json!({"trir_basis": "template"}))).unwrap(),
            "TRIR"
        ),
        6.0
    ));
    assert!(cl(
        val(
            &hse_report(&with(&data, json!({"rate_base": "1000000"}))).unwrap(),
            "LTIFR"
        ),
        10.0
    ));
    let zero = hse_report(&d(json!({"lagging": [{"item": "fatality", "today": 1}],
        "manhours": [{"position": "x", "nw_manpower": 0, "nw_hours": 8}]})))
    .unwrap();
    assert!(val(&zero, "LTIFR").is_null());
}

// --------------------------------------------------------------------------- survey

#[test]
fn gps_point_and_logsheet() {
    let out = gps_point(&example("gps_point")).unwrap();
    assert!(close(f(val(&out, "Latitude")), -6.13409708, 1e-3, 1e-7));
    assert!(close(f(val(&out, "Longitude")), 106.89360378, 1e-3, 1e-7));
    let a = parse_angle(Some(&json!("6 8 2.74947 LS")), "N", "S")
        .unwrap()
        .unwrap();
    assert!((a + 6.13409708).abs() < 1e-7);
    let out = gps_logsheet(&example("gps_logsheet")).unwrap();
    assert_eq!(f(val(&out, "Session duration")), 9.0);
    assert_eq!(val(&out, "Day of year (UTC)"), &json!(293));
    assert_eq!(val(&out, "Start (UTC)"), "2025-10-20 01:00");
    assert_eq!(f(val(&out, "Antenna height difference")), 0.0);
    assert!(gps_logsheet(&d(
        json!({"start_date": "2025-10-20", "start_time": "25:00"})
    ))
    .is_err());
}

#[test]
fn topographic_and_benchmark() {
    let out = topographic(&d(json!({"points": [
        {"point": "1", "easting": 100, "northing": 200, "elevation": 10.5, "code": "TREE"},
        {"point": "2", "easting": 150, "northing": 260, "elevation": 12.25, "code": "ROAD"},
        {"point": "3", "easting": 120, "northing": 230, "elevation": 9.75, "code": "ROAD"}]})))
    .unwrap();
    assert_eq!(val(&out, "Points"), &json!(3));
    assert_eq!(f(val(&out, "Easting range")), 50.0);
    assert_eq!(f(val(&out, "Lowest elevation")), 9.75);
    let first = &rows_of(&out, "Points per feature code")[0];
    assert_eq!(first["Code"], "ROAD");
    assert_eq!(first["Points"], json!(2));
    let r = rows_of(
        &benchmark(&example("benchmark")).unwrap(),
        "Between benchmarks",
    );
    assert_eq!(r[0]["From"], "BM.01");
    assert!((f(&r[0]["Horizontal distance (m)"]) - 1.774f64.hypot(190.297)).abs() < 1e-3);
    assert!((f(&r[1]["Height difference (m)"]) - 1.541).abs() < 1e-6);
}

fn square() -> Vec<Value> {
    vec![
        json!({"station": "B", "angle_d": 270, "distance": 100}),
        json!({"station": "P1", "angle_d": 270, "distance": 100}),
        json!({"station": "P2", "angle_d": 270, "distance": 100}),
        json!({"station": "P3", "angle_d": 270, "distance": 100}),
        json!({"station": "B", "angle_d": 0}),
    ]
}

fn run_loop(stations: Vec<Value>, extra: Value) -> Value {
    let base = d(
        json!({"traverse_type": "closed", "start_ref_e": 1000, "start_ref_n": 800, "start_e": 1000,
                        "start_n": 1000, "stations": stations}),
    );
    traverse(&with(&base, extra)).unwrap()
}

#[test]
fn traverse_closed_loop_hand_checked() {
    let exact = run_loop(square(), json!({}));
    assert_eq!(f(val(&exact, "Angular misclosure")), 0.0);
    assert_eq!(f(val(&exact, "Linear misclosure")), 0.0);
    // 10″ angle error: misclosure 10″ spread as −2″ on each of the five angles; tolerance 10√5.
    let mut st = square();
    st[1]["angle_s"] = json!(10);
    let out = run_loop(st, json!({}));
    assert_eq!(f(val(&out, "Angular misclosure")), 10.0);
    assert!(close(
        f(val(&out, "Angular tolerance")),
        10.0 * 5f64.sqrt(),
        3e-3,
        1e-9
    ));
    assert!(rows_of(&out, "Adjusted traverse")
        .iter()
        .all(|r| f(&r["Angle correction (″)"]) == -2.0));
    // Leg P2-P3 measured 2 cm too long: fE = −0.02, fN = 0, precision 400.02 / 0.02.
    let mut st = square();
    st[2]["distance"] = json!(100.02);
    let out = run_loop(st, json!({}));
    assert!(close(
        f(val(&out, "Misclosure in easting fE")),
        -0.02,
        1e-3,
        1e-6
    ));
    assert!(f(val(&out, "Misclosure in northing fN")).abs() < 1e-6);
    assert!((f(val(&out, "Linear misclosure")) - 0.02).abs() < 1e-6);
    assert_eq!(val(&out, "Precision (1 : X)"), &json!(20001));
    let rows = rows_of(&out, "Adjusted traverse");
    let last = rows.last().unwrap();
    assert!(
        (f(&last["Easting (m)"]) - 1000.0).abs() < 1e-3
            && (f(&last["Northing (m)"]) - 1000.0).abs() < 1e-3
    );
    // Bowditch: each leg gets fE × d / Σd back.
    assert!((f(&rows[0]["Correction E (m)"]) - 0.02 * 100.0 / 400.02).abs() < 1e-4);
    // Counter-clockwise angles of the same loop.
    let left: Vec<Value> = square()
        .into_iter()
        .map(|mut s| {
            s["angle_d"] = json!(if s["angle_d"] == 270 { 90 } else { 0 });
            s
        })
        .collect();
    assert_eq!(
        f(val(
            &run_loop(left, json!({"angle_direction": "left"})),
            "Angular misclosure"
        )),
        0.0
    );
}

#[test]
fn traverse_link_and_errors() {
    // A(0,-100) -> B(0,0) -> P(0,100) -> C(0,200) -> D(0,300): straight line, all angles 180°.
    let data = d(
        json!({"start_ref_e": 0, "start_ref_n": -100, "start_e": 0, "start_n": 0, "end_e": 0, "end_n": 200,
        "end_ref_e": 0, "end_ref_n": 300,
        "stations": [{"station": "B", "angle_d": 180, "distance": 100}, {"station": "P", "angle_d": 180, "distance": 100.01},
                     {"station": "C", "angle_d": 179, "angle_m": 59, "angle_s": 50}]}),
    );
    let out = traverse(&data).unwrap();
    assert_eq!(f(val(&out, "Angular misclosure")), -10.0);
    assert!(close(
        f(val(&out, "Misclosure in northing fN")),
        0.01,
        1e-3,
        1e-6
    ));
    assert_eq!(val(&out, "Angular check"), "Within tolerance");
    assert!(traverse(&d(
        json!({"start_e": 0, "start_n": 0, "stations": square()})
    ))
    .is_err());
}

fn levels() -> Value {
    json!([{"point": "BM1", "bs": 1.5}, {"point": "CP1", "fs": 1.2, "bs": 1.8, "distance": 100},
           {"point": "A", "is_reading": 2.0, "distance": 50}, {"point": "CP2", "fs": 1.6, "bs": 1.3, "distance": 50},
           {"point": "BM1", "fs": 1.805, "distance": 200}])
}

#[test]
fn levelling_rise_and_fall_hand_checked() {
    let out = levelling(&d(
        json!({"start_elevation": 100.0, "closure": "loop", "readings": levels()}),
    ))
    .unwrap();
    assert_eq!(f(val(&out, "ΣBS")), 4.6);
    assert_eq!(f(val(&out, "ΣFS")), 4.605);
    assert_eq!(val(&out, "Arithmetic check"), "Correct");
    assert_eq!(f(val(&out, "Misclosure")), -5.0);
    assert!(cl(val(&out, "Allowable misclosure"), 8.0 * 0.4f64.sqrt()));
    assert_eq!(val(&out, "Closure check"), "Within tolerance");
    assert_eq!(val(&out, "Set-ups"), &json!(3));
    let book = rows_of(&out, "Level book (rise and fall)");
    assert_eq!(book[2]["Fall (m)"], "0.200");
    assert_eq!(book[2]["Reduced level (m)"], "100.100");
    assert!((f(&book[1]["Correction (m)"]) - 0.00125).abs() < 1e-4);
    assert_eq!(book[book.len() - 1]["Adjusted level (m)"], "100.000");
    // Without distances the misclosure is spread by set-up: CP1 is read from the first of three set-ups.
    let no_dist: Vec<Value> = levels()
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let mut r = r.clone();
            r.as_object_mut().unwrap().remove("distance");
            r
        })
        .collect();
    let book = rows_of(
        &levelling(&d(json!({"start_elevation": 100.0, "readings": no_dist}))).unwrap(),
        "Level book (rise and fall)",
    );
    assert!((f(&book[1]["Correction (m)"]) - 0.005 / 3.0).abs() < 1e-4);
    let link = levelling(&d(
        json!({"start_elevation": 100.0, "end_elevation": 100.010, "closure": "link",
                                   "readings": levels(), "allowable_factor": 12}),
    ))
    .unwrap();
    assert_eq!(f(val(&link, "Misclosure")), -15.0);
    assert_eq!(val(&link, "Closure check"), "Exceeds tolerance");
    assert!(levelling(&d(json!({"start_elevation": 100.0, "readings": [{"point": "A", "fs": 1.0}, {"point": "B", "fs": 1.2}]}))).is_err());
}

// --------------------------------------------------------------------------- geotechnical

#[test]
fn pocket_penetrometer_and_test_pit() {
    let out = pocket_penetrometer(&example("pocket_penetrometer")).unwrap();
    let r = rows_of(&out, "Pocket penetrometer");
    assert_eq!(r.len(), 15);
    assert!(cl(&r[0]["qu (kPa)"], 98.07));
    assert_eq!(r[0]["Consistency"], "Medium stiff");
    assert_eq!(r[10]["Consistency"], "Stiff");
    let out = test_pit(&example("test_pit")).unwrap();
    assert_eq!(val(&out, "Layers"), &json!(4));
    assert_eq!(f(val(&out, "Logged depth")), 2.0);
    assert!(cl(val(&out, "Maximum qu"), 3.0 * 98.0665));
    assert!(!out["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap().contains("not continuous")));
}

/// Template results: depth, σ'v, CN, CR, N60, (N1)60.
const SPT_EXPECTED: [(f64, f64, f64, f64, f64, Option<f64>); 16] = [
    (1.0, 19.0, 1.7, 0.75, 177.589, Some(301.902)),
    (2.5, 43.0, 1.7, 0.85, 11.971, None),
    (4.0, 65.5, 1.5267, 0.85, 7.367, None),
    (5.5, 88.0, 1.1364, 0.95, 7.204, None),
    (7.0, 110.5, 0.905, 0.95, 5.146, None),
    (8.5, 133.0, 0.7519, 1.0, 8.667, None),
    (10.0, 147.5, 0.678, 1.0, 6.5, None),
    (11.5, 155.0, 0.6452, 1.0, 7.583, None),
    (13.0, 162.5, 0.6154, 1.0, 9.75, None),
    (14.5, 171.5, 0.5831, 1.0, 11.917, None),
    (16.0, 180.5, 0.577, 1.0, 10.833, None),
    (17.5, 188.0, 0.577, 1.0, 9.75, None),
    (19.0, 197.0, 0.577, 1.0, 15.167, None),
    (20.5, 210.5, 0.6164, 1.0, 138.125, Some(85.145)),
    (22.0, 224.0, 0.592, 1.0, 184.167, Some(109.031)),
    (23.0, 0.0, 0.0, 1.0, 241.429, Some(139.318)),
];

fn spt_rows(data: &Data) -> Vec<&Map<String, Value>> {
    data["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_object)
        .collect()
}

#[test]
fn spt_template_options_reproduce_template() {
    let data = example("spt_corrected");
    let header = with(&data, json!({"gamma_w": 10, "cn_method": "template"}));
    let out = spt_correction(&header, &spt_rows(&data)).unwrap();
    let got = rows_of(&out, "SPT corrections");
    assert_eq!(got.len(), SPT_EXPECTED.len());
    for (g, (depth, sve, cn, cr, n60, n160)) in got.iter().zip(SPT_EXPECTED) {
        assert_eq!(f(&g["Depth (m)"]), depth);
        assert_eq!(f(&g["CR"]), cr);
        assert!(close(f(&g["N60"]), n60, 6e-4, 1e-9), "{depth}");
        if sve != 0.0 {
            assert!(
                close(f(&g["σ'v (kPa)"]), sve, 6e-4, 1e-9) && close(f(&g["CN"]), cn, 1e-3, 1e-9),
                "{depth}"
            );
        }
        match n160 {
            None => assert!(g["(N1)60"].is_null() && g["N corrected"] == g["N60"]),
            Some(x) => assert!(close(f(&g["(N1)60"]), x, 6e-4, 1e-9)),
        }
    }
    assert_eq!(val(&out, "Refusals"), &json!(4));
    assert_eq!(got[0]["Remark"], "Refusal");
}

#[test]
fn spt_default_corrections_hand_checked() {
    let data = example("spt_corrected");
    let got = rows_of(
        &spt_correction(&data, &spt_rows(&data)).unwrap(),
        "SPT corrections",
    );
    let sand = got.iter().find(|g| f(&g["Depth (m)"]) == 20.5).unwrap();
    let sv: f64 = 323.5; // same unit weights as the template
    let sve = sv - 9.81 * (20.5 - 9.2);
    let cn = (100.0f64 / sve).sqrt();
    let n60 = 51.0 * 30.0 / 12.0 * 65.0 / 60.0;
    assert!(close(f(&sand["σ'v (kPa)"]), sve, 6e-4, 1e-9));
    assert!(close(f(&sand["CN"]), cn, 1e-3, 1e-9));
    assert!(close(f(&sand["(N1)60"]), n60 * cn, 1e-3, 1e-9));
    let clay = got.iter().find(|g| f(&g["Depth (m)"]) == 10.0).unwrap();
    assert!(clay["CN"].is_null());
    assert_eq!(clay["Consistency / density"], "Medium stiff");
    assert_eq!(cb_factor(Some(60.0)), 1.0);
    assert_eq!(cb_factor(Some(115.0)), 1.0);
    assert_eq!(cb_factor(Some(150.0)), 1.05);
    assert_eq!(cb_factor(Some(200.0)), 1.15);
    assert!(
        (cb_factor(Some(132.5)) - 1.025).abs() < 1e-9
            && (cb_factor(Some(175.0)) - 1.10).abs() < 1e-9
    );
    assert_eq!(cb_factor(Some(250.0)), 1.15);
    assert_eq!(cr_factor(0.5), 0.75);
    assert_eq!(cr_factor(3.5), 0.80);
    assert_eq!(cr_factor(5.0), 0.85);
    assert_eq!(cr_factor(8.0), 0.95);
    assert_eq!(cr_factor(35.0), 1.0);
    // Borehole-page style rows: depth, n, uscs, penetration in mm.
    let rows = [
        d(json!({"depth": 2, "n": 10, "uscs": "SM"})),
        d(json!({"depth": 4, "n": 50, "penetration_mm": 150, "uscs": "CL"})),
    ];
    let refs: Vec<&Data> = rows.iter().collect();
    let out = spt_correction(&d(json!({"energy_ratio": 60, "stick_up": 0})), &refs).unwrap();
    let r = rows_of(&out, "SPT corrections");
    assert_eq!(r[0]["Soil"], "Sand");
    assert!((f(&r[0]["N60"]) - 7.5).abs() < 1e-9);
    assert_eq!(f(&r[1]["N (300 mm)"]), 100.0);
    // Stick-up not recorded: 1.5 m is assumed, so the 2 m test has 3.5 m of rod (CR 0.80).
    let out = spt_correction(&d(json!({"energy_ratio": 60})), &refs[..1]).unwrap();
    assert!((f(&rows_of(&out, "SPT corrections")[0]["N60"]) - 8.0).abs() < 1e-9);
    assert!(out["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap().contains("1.5 m")));
    assert!(spt_correction(&Data::new(), &[]).is_err());
}

/// Template input sheet: f_uc, t_uc, su_uc_kpa, su_rc_kpa, sensitivity.
const FVST_EXPECTED: [(f64, f64, f64, f64, f64); 4] = [
    (59.328, 711.936, 88.2864, 54.057, 1.6332),
    (56.042, 672.504, 83.3969, 49.167, 1.6962),
    (54.399, 652.788, 80.9517, 46.7223, 1.7326),
    (52.756, 633.072, 78.5069, 44.277, 1.7731),
];

#[test]
fn fvst_against_template_and_bjerrum_cap() {
    let base = example("fvst");
    let out = fvst(&base).unwrap();
    let (force, torque, su, su_r, st) = FVST_EXPECTED[0];
    assert!(
        close(f(val(&out, "Peak force")), force, 1e-4, 1e-9)
            && close(f(val(&out, "Peak torque")), torque, 1e-4, 1e-9)
    );
    assert!(close(f(val_u(&out, "su peak", "kPa")), su, 2e-4, 1e-9));
    assert!(close(
        f(val_u(&out, "su remoulded", "kPa")),
        su_r,
        2e-4,
        1e-9
    ));
    assert!(close(f(val(&out, "Sensitivity St")), st, 1e-3, 1e-9));
    // PI 14 gives μ = 1.08 in the template; it is limited to one.
    assert_eq!(f(val(&out, "Bjerrum μ")), 1.0);
    assert_eq!(
        val(&out, "Corrected su peak"),
        val_u(&out, "su peak", "kPa")
    );
    // The other template rows: same dial series shifted by −2, −3, −4 divisions.
    for (shift, (_, _, su, _, st)) in [2.0, 3.0, 4.0].into_iter().zip(&FVST_EXPECTED[1..]) {
        let rows: Vec<Value> = base["readings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let mut r = r.clone();
                r["dial_uc"] = json!(f(&r["dial_uc"]) - shift);
                r["dial_rc"] = json!(f(&r["dial_rc"]) - shift);
                r
            })
            .collect();
        let out = fvst(&with(
            &base,
            json!({"readings": rows, "plasticity_index": 40}),
        ))
        .unwrap();
        assert!(
            close(f(val_u(&out, "su peak", "kPa")), *su, 2e-4, 1e-9)
                && close(f(val(&out, "Sensitivity St")), *st, 1e-3, 1e-9)
        );
        let mu = 1.7 - 0.54 * 40f64.log10();
        assert!(close(f(val(&out, "Bjerrum μ")), mu, 1e-3, 1e-3));
        assert!(close(
            f(val(&out, "Corrected su peak")),
            mu * f(val_u(&out, "su peak", "kPa")),
            1e-3,
            1e-9
        ));
    }
    // Process sheet: the template converts with 30.54 cm per foot (87.89 kPa); 30.48 gives 88.24 kPa.
    let uc = [
        26.0, 28.0, 34.0, 29.0, 27.5, 25.0, 24.0, 23.0, 23.0, 23.0, 23.5, 22.0, 22.0, 21.5, 21.0,
    ];
    let rc = [
        12.0, 14.0, 16.0, 20.0, 17.0, 17.0, 16.5, 16.5, 15.0, 14.0, 13.0, 11.0, 10.5, 10.5, 10.0,
    ];
    let readings: Vec<Value> = uc
        .iter()
        .zip(rc)
        .enumerate()
        .map(|(i, (u, r))| json!({"rotation": 5 * (i + 1), "dial_uc": u, "dial_rc": r}))
        .collect();
    let proc = d(
        json!({"vane_size": "2.5", "torque_arm": "12", "calib_a": 1.64259166666667, "calib_b": 3.44622222222222,
                        "readings": readings}),
    );
    let out = fvst(&proc).unwrap();
    assert!(close(f(val_u(&out, "su peak", "psf")), 1842.87, 1e-5, 1e-9));
    assert!(close(
        f(val_u(&out, "su peak", "kPa")),
        1842.87 * 0.04788026,
        1e-4,
        1e-9
    ));
    assert!(out["notes"].as_array().unwrap().contains(&json!(
        "Enter the plasticity index to apply the Bjerrum correction."
    )));
    // Vane from its dimensions: 2.5 × 5 in vane, K = 144 / (π D² (H/2 + D/6)).
    let out = fvst(&with(
        &proc,
        json!({"vane_size": "custom", "vane_diameter_mm": 63.5, "vane_height_mm": 127}),
    ))
    .unwrap();
    let k = 144.0 / (std::f64::consts::PI * 6.25 * (2.5 + 2.5 / 6.0));
    assert!(close(f(val(&out, "Vane constant K")), k, 1e-3, 1e-9));
    assert!(serde_json::to_string(&out).is_ok());
}

#[test]
fn permeability_constant_falling_rising() {
    let out = perm_constant(&example("perm_constant")).unwrap();
    let fct = 2.0 * std::f64::consts::PI * 0.5 / (0.5f64 / 0.115).asinh();
    let k1 = 7e-3 / 60.0 / (fct * 1.70);
    let first = &rows_of(&out, "Constant head readings")[0];
    assert!(
        close(f(&first["k (m/s)"]), k1, 1e-3, 1e-9)
            && close(f(val(&out, "Shape factor F")), fct, 1e-3, 1e-9)
    );
    // Head computed when not entered: water at the casing top (0.5 m) + groundwater depth 1.3 m.
    let mut data = example("perm_constant");
    data.remove("head");
    assert_eq!(f(val(&perm_constant(&data).unwrap(), "Head H")), 1.8);
    assert!((shape_factor("casing_end", None, 0.1).unwrap() - 0.275).abs() < 1e-12);
    assert!((shape_factor("casing_end_boundary", None, 0.1).unwrap() - 0.2).abs() < 1e-12);
    assert!(
        (shape_factor("section_boundary", Some(1.0), 0.1).unwrap()
            - 2.0 * std::f64::consts::PI / 20f64.asinh())
        .abs()
            < 1e-9
    );
    // Falling and rising head built from k = 1e-5 m/s.
    let fct = 2.0 * std::f64::consts::PI * 1.0 / (1.0f64 / 0.1).asinh();
    let area = std::f64::consts::PI * 0.05f64.powi(2) / 4.0;
    let eq = 0.5 + 3.0;
    let geo = json!({"test_top": 5, "test_length": 1, "hole_diameter": 100, "casing_diameter": 50, "stick_up": 0.5, "gwl": 3});
    for rising in [false, true] {
        let sign = if rising { 1.0 } else { -1.0 };
        let rows: Vec<Value> = [0.0, 1.0, 2.0, 5.0, 10.0, 20.0]
            .iter()
            .map(|t| json!({"time_min": t, "depth_to_water": eq + sign * 2.0 * (-1e-5 * fct / area * t * 60.0).exp()}))
            .collect();
        let data = with(&d(geo.clone()), json!({"readings": rows}));
        let out = if rising {
            perm_rising(&data)
        } else {
            perm_falling(&data)
        }
        .unwrap();
        assert!(close(f(val_u(&out, "k", "m/s")), 1e-5, 1e-3, 1e-9));
    }
    assert!(perm_falling(&with(
        &d(geo),
        json!({"readings": [{"time_min": 0, "depth_to_water": 1}]})
    ))
    .is_err());
}

fn lugeon_run(flows: [f64; 5]) -> Value {
    let stages: Vec<Value> = ["A", "B", "C", "B", "A"]
        .iter()
        .zip([2, 4, 6, 4, 2])
        .zip(flows)
        .map(|((s, p), q)| json!({"stage": s, "pressure": p, "flow_lpm": q}))
        .collect();
    lugeon(&d(
        json!({"test_top": 10, "test_bottom": 15, "gauge_height": 1, "gwl": 5, "stages": stages}),
    ))
    .unwrap()
}

#[test]
fn lugeon_values_and_flow_behaviour() {
    let out = lugeon_run([10.6, 20.9, 31.2, 20.9, 10.6]);
    let p_w = 9.81 * (1.0 + 5.0) / 100.0;
    let rows = rows_of(&out, "Pressure stages");
    assert!(close(
        f(&rows[0]["Lugeon (Lu)"]),
        10.6 / 5.0 * 10.0 / (2.0 + p_w),
        1e-3,
        1e-9
    ));
    assert!(cl(val(&out, "Water column pressure"), p_w));
    assert_eq!(val(&out, "Flow behaviour"), "Laminar");
    let mean: f64 = rows.iter().map(|r| f(&r["Lugeon (Lu)"])).sum::<f64>() / 5.0;
    assert!(close(f(val(&out, "Lugeon value")), mean, 2e-3, 1e-9));
    assert_eq!(
        val(
            &lugeon_run([10.0, 20.0, 60.0, 20.0, 10.0]),
            "Flow behaviour"
        ),
        "Dilation"
    );
    assert_eq!(
        val(
            &lugeon_run([30.0, 40.0, 45.0, 40.0, 30.0]),
            "Flow behaviour"
        ),
        "Turbulent"
    );
    assert_eq!(
        val(&lugeon_run([5.0, 15.0, 30.0, 30.0, 25.0]), "Flow behaviour"),
        "Wash-out"
    );
    assert_eq!(
        val(&lugeon_run([25.0, 30.0, 30.0, 15.0, 5.0]), "Flow behaviour"),
        "Void filling"
    );
    // Volume over the stage duration and a pressure in kg/cm².
    let out = lugeon(&d(json!({"test_top": 0, "test_bottom": 5, "pressure_unit": "kgcm2", "stages": [
        {"pressure": 1, "volume_l": 100, "duration_min": 10}, {"pressure": 2, "volume_l": 200}, {"pressure": 1, "volume_l": 100}]})))
    .unwrap();
    assert!(close(
        f(&rows_of(&out, "Pressure stages")[0]["Effective pressure (bar)"]),
        0.980665 + 9.81 * 2.5 / 100.0,
        1e-3,
        1e-9
    ));
    assert!(lugeon(&d(json!({"test_top": 5, "test_bottom": 5, "stages": []}))).is_err());
}

#[test]
fn field_cbr_template_example_and_rules() {
    let data = example("cbr_field");
    let out = cbr_field(&data).unwrap();
    let expected = [
        0.0, 112.8, 231.867, 325.867, 404.2, 470.0, 554.6, 629.8, 726.933, 836.6, 924.333,
    ];
    let got: Vec<f64> = rows_of(&out, "Pressure readings")
        .iter()
        .map(|r| f(&r["Pressure A (psi)"]))
        .collect();
    assert_eq!(got.len(), expected.len());
    for (a, b) in got.iter().zip(expected) {
        assert!(close(*a, b, 1e-3, 1e-12), "{a} {b}");
    }
    assert!(cl(val(&out, "CBR Test A at 0.1 in"), 40.42));
    assert!(close(
        f(val(&out, "CBR Test A at 0.2 in")),
        48.46,
        2e-3,
        1e-9
    ));
    assert!(close(f(val(&out, "CBR Test A")), 48.46, 2e-3, 1e-9)); // 0.2 in is higher: reported, retest advised
    let avg = cbr_field(&with(&data, json!({"report_rule": "average"}))).unwrap();
    assert!(close(
        f(val(&avg, "CBR Test A")),
        (40.42 + 48.46) / 2.0,
        2e-3,
        1e-9
    ));
    let shifted = cbr_field(&with(&data, json!({"zero_a": 0.025}))).unwrap();
    assert!(cl(val(&shifted, "CBR Test A at 0.1 in"), 47.0)); // pressure read at 0.125 in
    assert!(cbr_field(&d(json!({"ring_factor": 9.4, "readings": [{"penetration": 0.1}, {"penetration": 0.2}, {"penetration": 0.3}]}))).is_err());
}

const PLT_EXPECTED: [(i64, f64, f64, f64); 13] = [
    (1, 281.65, 0.17164, 1.0867),
    (2, 563.3, 0.34329, 2.4967),
    (3, 844.95, 0.51493, 3.7233),
    (4, 1126.6, 0.68657, 4.76),
    (5, 1408.25, 0.85822, 5.91),
    (6, 1689.9, 1.02986, 7.2267),
    (7, 1971.55, 1.20151, 8.5267),
    (8, 2253.2, 1.37315, 10.1833),
    (9, 2534.85, 1.54479, 12.0233),
    (10, 2816.5, 1.71644, 13.9933),
    (11, 3098.15, 1.88808, 15.85),
    (12, 3379.8, 2.05972, 17.79),
    (13, 2816.5, 1.71644, 15.62),
];

#[test]
fn plate_load_test() {
    use std::f64::consts::PI;
    let data = example("plt");
    let out = plt(&data).unwrap();
    let rows = rows_of(&out, "Pressure and settlement");
    let step = |n: i64| rows.iter().find(|r| r["Step"] == json!(n)).unwrap();
    for (s, kg, p, set) in PLT_EXPECTED {
        let r = step(s);
        assert!(
            close(f(&r["Load (kg)"]), kg, 6e-4, 1e-9)
                && close(f(&r["Settlement (mm)"]), set, 6e-4, 1e-9),
            "{s}"
        );
        assert!(close(f(&r["Pressure (kg/cm²)"]), p, 1e-3, 1e-9)); // template uses π = 3.14
    }
    assert_eq!(step(13)["Branch"], "Unloading");
    assert_eq!(step(12)["Branch"], "Loading");
    assert!(close(
        f(val(&out, "Plate area")),
        PI * 45.72f64.powi(2) / 4.0,
        1e-4,
        1e-9
    ));
    let q_allow = 1.1 * 98.0665 / 2.0;
    assert!(cl(val(&out, "Allowable pressure"), q_allow));
    let s_allow = f(val(&out, "Settlement at the allowable pressure"));
    let area = PI * 0.4572f64.powi(2) / 4.0;
    let (p3, p4) = (
        844.95 * 9.80665 / 1000.0 / area,
        1126.6 * 9.80665 / 1000.0 / area,
    );
    assert!(close(
        s_allow,
        3.7233 + (q_allow - p3) / (p4 - p3) * (4.76 - 3.7233),
        1e-3,
        1e-9
    ));
    let e = PI / 4.0 * (1.0 - 0.42f64.powi(2)) * q_allow * 457.2 / s_allow / 1000.0;
    assert!(close(f(val(&out, "Elastic modulus E")), e, 2e-3, 1e-9));
    let p1 = 281.65 * 9.80665 / 1000.0 / area;
    let p2 = 563.3 * 9.80665 / 1000.0 / area;
    let p125 = p1 + (1.25 - 1.0867) / (2.4967 - 1.0867) * (p2 - p1);
    assert!(close(
        f(val(&out, "k at 1.25 mm (plate tested)")),
        p125 / 1.25,
        2e-3,
        1e-9
    ));
    let mut auto_data = data.clone();
    auto_data.remove("yield_pressure");
    let auto = plt(&auto_data).unwrap();
    let q = f(val_u(&auto, "Yield pressure", "kPa"));
    assert!(q > 0.0 && q < 2.06 * 98.0665);
    assert_eq!(
        val(&auto, "Yield pressure from"),
        "Two-line fit on the log–log curve"
    );
}

// --------------------------------------------------------------------------- geophysics

#[test]
fn resistivity_1d_k_factors_and_repeat_error() {
    use std::f64::consts::PI;
    let r = &rows_of(
        &resistivity_1d(&d(
            json!({"array": "wenner", "readings": [{"a": 10, "v1": 100, "i1": 200}]}),
        ))
        .unwrap(),
        "Apparent resistivity",
    )[0];
    assert!(cl(&r["K (m)"], 2.0 * PI * 10.0) && cl(&r["ρa mean (Ω·m)"], 2.0 * PI * 10.0 * 0.5));
    assert_eq!(f(&r["AB/2 (m)"]), 15.0);
    let out = resistivity_1d(&d(
        json!({"readings": [{"ab2": 10, "mn2": 1, "v1": 100, "i1": 100, "v2": 110, "i2": 100}]}),
    ))
    .unwrap();
    let r = &rows_of(&out, "Apparent resistivity")[0];
    assert!(cl(&r["K (m)"], PI * 99.0 / 2.0) && cl(&r["Repeat error (%)"], 10.0 / 105.0 * 100.0));
    assert_eq!(r["Check"], "");
    let flagged = resistivity_1d(&d(json!({"repeat_limit": 5, "readings": [{"ab2": 10, "mn2": 1, "v1": 100, "i1": 100, "v2": 110, "i2": 100}]}))).unwrap();
    assert_eq!(val(&flagged, "Readings to repeat"), &json!(1));
    assert!(resistivity_1d(&d(
        json!({"readings": [{"ab2": 1, "mn2": 2, "v1": 1, "i1": 1}]})
    ))
    .is_err());
}

#[test]
fn resistivity_2d_arrays_and_pseudo_section() {
    use std::f64::consts::PI;
    let expected = [
        ("wenner", 2.0 * PI * 10.0),
        ("dipole_dipole", PI * 2.0 * 3.0 * 4.0 * 5.0),
        ("wenner_schlumberger", PI * 2.0 * 3.0 * 5.0),
        ("pole_dipole", 2.0 * PI * 2.0 * 3.0 * 5.0),
    ];
    for (array, k) in expected {
        let out = resistivity_2d(&d(json!({"array": array, "spacing": 5, "readings": [{"n": 2, "v": 10, "i": 100}, {"n": 2, "v": 12, "i": 100}]}))).unwrap();
        let r = rows_of(&out, "Apparent resistivity");
        assert!(
            cl(&r[0]["K (m)"], k) && cl(&r[0]["ρa (Ω·m)"], k * 0.1),
            "{array}"
        );
        assert_eq!(f(&r[1]["C1 (m)"]), f(&r[0]["C1 (m)"]) + 5.0);
    }
    let out = resistivity_2d(&d(json!({"array": "wenner", "spacing": 5, "line_start": 0, "readings": [{"n": 1, "v": 10, "i": 100}]}))).unwrap();
    let r = &rows_of(&out, "Apparent resistivity")[0];
    let pos: Vec<f64> = ["C1 (m)", "P1 (m)", "P2 (m)", "C2 (m)"]
        .iter()
        .map(|k| f(&r[*k]))
        .collect();
    assert_eq!(pos, vec![0.0, 5.0, 10.0, 15.0]);
    assert_eq!(f(&r["Datum x (m)"]), 7.5);
    assert!(cl(&r["Pseudo-depth (m)"], 0.519 * 5.0));
    let pseudo = &out["charts"][0];
    assert_eq!(pseudo["kind"], "value");
    assert_eq!(f(&pseudo["points"][0][0]), 7.5);
    assert!((f(&pseudo["points"][0][1]) - 2.595).abs() < 1e-9);
    assert_eq!(pseudo["y"]["reverse"], true);
    assert!(close(
        geophysics::pseudo_depth("dipole_dipole", 1.0, 1.0).unwrap(),
        0.416,
        1e-3,
        1e-9
    ));
    assert!(geophysics::pseudo_depth("dipole_dipole", 10.0, 1.0).unwrap() > 2.236);
}

fn downhole_rows(x: f64) -> Vec<Value> {
    let (mut t, mut prev) = (0.0, 0.0);
    (1..11)
        .map(|z| {
            let slant = (z as f64).hypot(x);
            t += (slant - prev) / if z <= 5 { 150.0 } else { 300.0 };
            prev = slant;
            json!({"depth": z, "ts": t * 1000.0, "tp": t * 1000.0 / 2.5})
        })
        .collect()
}

#[test]
fn downhole_interval_velocity_and_vs30() {
    let out = downhole(&d(
        json!({"source_offset": 2.0, "unit_weight": 18, "readings": downhole_rows(2.0)}),
    ))
    .unwrap();
    let r = rows_of(&out, "Downhole velocities");
    assert!(
        cl(&r[0]["Slant distance (m)"], 1f64.hypot(2.0))
            && cl(&r[2]["Vs interval (m/s)"], 150.0)
            && cl(&r[7]["Vs interval (m/s)"], 300.0)
    );
    assert!(cl(&r[7]["Vp interval (m/s)"], 750.0) && f(&r[7]["Vs apparent (m/s)"]) < 300.0);
    assert!(cl(
        &r[7]["Gmax (MPa)"],
        18.0 / 9.81 * 300f64.powi(2) / 1000.0
    ));
    let nu = (2.5f64.powi(2) - 2.0) / (2.0 * (2.5f64.powi(2) - 1.0));
    assert!(
        cl(&r[7]["ν"], nu)
            && cl(
                &r[7]["E (MPa)"],
                2.0 * 18.0 / 9.81 * 300f64.powi(2) / 1000.0 * (1.0 + nu)
            )
    );
    assert!(cl(val(&out, "Vs30"), 30.0 / (5.0 / 150.0 + 25.0 / 300.0)));
    assert!(val(&out, "Site class (SNI 1726:2019)")
        .as_str()
        .unwrap()
        .starts_with("SD"));
    assert_eq!(r[0]["Check"], "Close to the source");
    assert_eq!(r[9]["Check"], "");
    assert!(downhole(&d(json!({"readings": downhole_rows(2.0)}))).is_err());
}

#[test]
fn crosshole_direct_and_interval() {
    let rows: Vec<Value> = [2, 4, 6]
        .iter()
        .map(|d| json!({"depth": d, "tp1": 2.0, "ts1": 10.0, "tp2": 4.0, "ts2": 20.0}))
        .collect();
    let out = crosshole(&d(
        json!({"spacing_r1": 3, "spacing_r2": 6, "unit_weight": 19, "readings": rows}),
    ))
    .unwrap();
    let r = &rows_of(&out, "Crosshole velocities")[0];
    assert!(
        cl(&r["Vs direct R1 (m/s)"], 300.0)
            && cl(&r["Vp interval (m/s)"], 1500.0)
            && cl(&r["Vs interval (m/s)"], 300.0)
    );
    let nu = (1500f64.powi(2) - 2.0 * 300f64.powi(2)) / (2.0 * (1500f64.powi(2) - 300f64.powi(2)));
    let g = 19.0 / 9.81 * 300f64.powi(2) / 1000.0;
    assert!(cl(&r["ν"], nu) && cl(&r["Gmax (MPa)"], g) && cl(&r["E (MPa)"], 2.0 * g * (1.0 + nu)));
    assert!(cl(val(&out, "Vs30"), 300.0));
}

fn thermal_rows() -> Vec<Value> {
    let (q, lam) = (10.0, 1.5);
    let s = q / (4.0 * std::f64::consts::PI * lam);
    let mut rows: Vec<Value> = (1..61)
        .map(|t| json!({"time": t, "temperature": 25.0 + s * (t as f64).ln()}))
        .collect();
    rows.extend((61..121).map(|t| {
        let t = t as f64;
        json!({"time": t as i64, "temperature": 25.0 + s * (t / (t - 60.0)).ln(), "phase": "cooling"})
    }));
    rows
}

#[test]
fn thermal_needle_probe() {
    let rows = thermal_rows();
    let out = thermal_resistivity(&d(json!({"heat_input": 10.0, "readings": rows}))).unwrap();
    assert!(cl(val(&out, "λ heating"), 1.5) && cl(val(&out, "λ cooling"), 1.5));
    assert!(cl(val_u(&out, "Thermal resistivity R", "m·K/W"), 1.0 / 1.5));
    assert!(cl(val_u(&out, "Thermal resistivity R", "°C·cm/W"), 66.67));
    // Q = E I / L: 4 V × 0.5 A over 0.1 m = 20 W/m, twice the heat for the same slope.
    let out = thermal_resistivity(&d(
        json!({"current": 0.5, "voltage": 4, "probe_length": 100, "readings": rows[..60]}),
    ))
    .unwrap();
    assert!(cl(val(&out, "Heat input Q"), 20.0) && cl(val(&out, "Thermal conductivity λ"), 3.0));
    assert!(thermal_resistivity(&d(json!({"readings": rows}))).is_err());
}

// --------------------------------------------------------------------------- API round trip (calculation part)

#[test]
fn worksheet_round_trip_calculations() {
    let data = example("spt_corrected");
    let out = spt_corrected(&data).unwrap();
    assert!(out["summary"].as_str().unwrap().starts_with("Tests = 16"));
    assert_eq!(out["tables"][0]["title"], "SPT corrections");
    let tbl = &out["tables"][0];
    let cols = tbl["columns"].as_array().unwrap();
    let key: Vec<&Value> = tbl["key"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &cols[i.as_u64().unwrap() as usize])
        .collect();
    assert_eq!(
        key,
        vec![
            "Depth (m)",
            "N (300 mm)",
            "N60",
            "N corrected",
            "Consistency / density"
        ]
    );
    assert_eq!(cols[tbl["note"].as_u64().unwrap() as usize], "Remark");
    // A half-filled worksheet gives a calculation error (stored with the record).
    assert!(traverse(&d(json!({"stations": [{"station": "A", "angle_d": 90}]}))).is_err());
    let out = levelling(&d(json!({"start_elevation": 10, "readings": [{"point": "BM", "bs": 1.0}, {"point": "BM", "fs": 1.002, "distance": 100}]}))).unwrap();
    assert!(out["summary"]
        .as_str()
        .unwrap()
        .starts_with("Misclosure = -2"));
}

// --------------------------------------------------------------------------- daily report (test_field_qc.py)

#[test]
fn daily_report_old_record_still_valid_and_new_fields_optional() {
    let data = d(
        json!({"report_no": 3.0, "weather_morning": "clear", "weather_day": "drizzle", "weather_afternoon": "heavy_rain",
        "drilling": [{"borehole": "BH-1", "plan_depth": 30.0, "prev_depth": 10.0, "today_depth": 5.0}]}),
    );
    let out = daily_report(&data).unwrap();
    assert_eq!(f(val(&out, "Drilled today")), 5.0);
    assert!(!out["summary"].as_str().unwrap().contains("Hours lost"));
}

#[test]
fn daily_report_delays_materials_crew_and_direction() {
    let data = d(json!({
        "weather_morning": "storm", "ground": "muddy", "access": "difficult", "rainfall": 35.0, "fit_for_work": "no",
        "manpower": [{"role": "Driller", "qty": 2.0}, {"role": "Helper", "qty": 4.0}], "crew_count": 7.0,
        "delays": [{"cause": "weather", "hours": 3.0}, {"cause": "breakdown", "hours": 1.5}, {"cause": "weather", "hours": 0.5}],
        "materials": [{"material": "Bentonite", "qty": 2.0, "unit": "sack"}],
        "pm_direction": "Move the rig to BH-2 tomorrow", "pm_direction_by": "pm@example.com", "pm_direction_date": "2026-10-21"}));
    let out = daily_report(&data).unwrap();
    // hours lost 3 + 1.5 + 0.5 = 5; weather 3.5 h = 70 %
    assert_eq!(f(val(&out, "Hours lost")), 5.0);
    assert_eq!(f(val(&out, "Manpower")), 7.0);
    assert_eq!(val(&out, "Site fit for work"), "No");
    let by_cause = rows_of(&out, "Hours lost by cause");
    assert_eq!(by_cause[0]["Delay cause"], "Weather (rain, lightning)");
    assert_eq!(f(&by_cause[0]["Share (%)"]), 70.0);
    let notes = out["notes"].as_array().unwrap();
    assert!(notes.contains(&json!(
        "The crew on site differs from the total of the manpower table; check both."
    )));
    assert!(notes.contains(&json!(
        "Give the reason why the site was not fully fit for work."
    )));
}
