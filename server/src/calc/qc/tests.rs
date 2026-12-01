//! Port of backend/tests/test_field_qc.py (the calculation parts): sand cone, DCP and the
//! pre-drilling checklist. Expected numbers are worked out by hand in the comments.

use serde_json::{json, Value};

use super::*;
use crate::calc::field::tests::{d, examples, f, rows_of, val};
use crate::calcbase::Data;

fn with(base: &Data, extra: Value) -> Data {
    let mut out = base.clone();
    out.extend(d(extra));
    out
}

#[test]
fn new_sheets_examples_calculate() {
    let reg: std::collections::HashMap<&str, CalcFn> = registry()
        .into_iter()
        .chain(crate::calc::field::registry())
        .collect();
    let mut seen = Vec::new();
    for (key, name, data) in examples() {
        if !["predrill_checklist", "sand_cone", "dcp", "daily_report"].contains(&key.as_str()) {
            continue;
        }
        let out = reg[name.as_str()](&data).unwrap_or_else(|e| panic!("{key}: {}", e.0));
        assert!(
            !out["summary"].as_str().unwrap().is_empty()
                && !out["method"].as_str().unwrap().is_empty(),
            "{key}"
        );
        seen.push(key);
    }
    assert_eq!(seen.len(), 4);
}

fn sand() -> Data {
    d(
        json!({"calibration": [{"mass": 3962, "volume": 2830}], "cone_mass": 1600, "mdd": 1.85, "omc": 14, "spec_min": 95,
             "moisture_tolerance": 2,
             "points": [{"point": "A", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w_tin": 20, "w_wet": 132, "w_dry": 120},
                        {"point": "B", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w": 17},
                        {"point": "C", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "speedy": 20}]}),
    )
}

#[test]
fn sand_cone_hand_calculation() {
    let data = sand();
    let out = sand_cone(&data).unwrap();
    let r = rows_of(&out, "Field density");
    // ρ sand = 3962 / 2830 = 1.400; sand in hole = 3600 − 1600 = 2000 g; V = 1428.6 cm³; ρ = 2850 / 1428.6 = 1.995
    assert!((f(&r[0]["Hole volume (cm³)"]) - 1428.6).abs() <= 0.5);
    assert!((f(&r[0]["Wet density (g/cm³)"]) - 1.995).abs() <= 1e-3);
    // w = 12 / 100 = 12 %; ρd = 1.995 / 1.12 = 1.781; RC = 96.3 % → pass (w − OMC = −2, within ± 2)
    assert_eq!(f(&r[0]["Water content (%)"]), 12.0);
    assert!((f(&r[0]["Relative compaction (%)"]) - 96.28).abs() <= 0.01);
    assert_eq!(r[0]["Result"], "Pass");
    assert!((f(&r[0]["Dry unit weight (kN/m³)"]) - 1.78125 * 9.80665).abs() <= 0.01);
    // B: ρd = 1.995 / 1.17 = 1.705 → RC 92.2 % → fail; C: speedy 20 % wet basis → w = 25 %
    assert_eq!(r[1]["Result"], "Fail");
    assert_eq!(f(&r[2]["Water content (%)"]), 25.0);
    assert_eq!(r[2]["Moisture from"], "Speedy");
    assert_eq!(val(&out, "Points passed"), &json!(1));
    assert_eq!(val(&out, "Points failed"), &json!(2));
    assert!((speedy_to_dry_basis(20.0).unwrap() - 25.0).abs() < 1e-12);
    assert!(sand_cone(&with(&data, json!({"cone_mass": 3700}))).is_err()); // cone takes more sand than was used
    let mut points = data["points"].as_array().unwrap().clone();
    points.push(
        json!({"point": "D", "mass_before": 6000, "mass_after": 4500, "wet_soil": 100, "w": 9}),
    );
    let bad = sand_cone(&with(&data, json!({"points": points}))).unwrap();
    assert_eq!(
        rows_of(&bad, "Field density")[3]["Remark"],
        "No sand left in the hole: check the masses"
    );
    assert_eq!(val(&bad, "Points failed"), &json!(2));
    let oven = sand_cone(&with(&data, json!({"points": [
        {"point": "E", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w_tin": 20, "w_wet": 100, "w_dry": 120}]})))
    .unwrap();
    assert_eq!(
        rows_of(&oven, "Field density")[0]["Remark"],
        "Oven masses not valid: wet ≥ dry > container"
    );
    assert!(sand_cone(&with(&data, json!({"calibration": [], "cone_mass": 1600}))).is_err());
}

#[test]
fn sand_cone_cone_trials_and_small_hole() {
    let out = sand_cone(&d(json!({"sand_density": 1.4, "cone_trials": [{"before": 6500, "after": 4905}, {"before": 6480, "after": 4875}],
        "max_particle": "25", "points": [{"point": "P", "mass_before": 6000, "mass_after": 2400, "wet_soil": 2850, "w": 10}]})))
    .unwrap();
    assert_eq!(f(val(&out, "Sand in the cone")), 1600.0); // (1595 + 1605) / 2
    assert_eq!(
        rows_of(&out, "Field density")[0]["Remark"],
        "Hole below the minimum volume"
    ); // 1428.6 < 2125 cm³ for 25 mm
    assert!(out["notes"].as_array().unwrap().contains(&json!(
        "Enter the maximum dry density of the Proctor test to get the relative compaction."
    )));
}

#[test]
fn dcp_correlations() {
    // ASTM D6951: CBR = 292 / DPI^1.12 (10^2.465 = 291.7)
    let astm = cbr_from_dpi(10.0, "astm").unwrap();
    assert!((astm - 10f64.powf(2.465) / 10f64.powf(1.12)).abs() <= 1e-9 * astm);
    assert!((astm - 22.13).abs() <= 0.01);
    let cl = cbr_from_dpi(30.0, "cl").unwrap();
    assert!((cl - 1.0 / (0.017019f64 * 30.0).powi(2)).abs() <= 1e-9 * cl); // 3.84
    assert!((cbr_from_dpi(30.0, "ch").unwrap() - 11.61).abs() <= 0.01); // 1 / (0.002871 × 30)
    let bm = cbr_from_dpi(10.0, "binamarga").unwrap();
    assert!((bm - 10f64.powf(2.8135 - 1.313)).abs() <= 1e-9 * bm); // 31.66
}

fn dcp_readings() -> Value {
    json!([{"blows": 0, "reading": 100}, {"blows": 5, "reading": 150}, {"blows": 5, "reading": 190}, {"blows": 10, "reading": 240}])
}

#[test]
fn dcp_layers_hammer_factor_and_cumulative_blows() {
    let out = dcp(&d(json!({"readings": dcp_readings(),
        "layers": [{"top": 0, "bottom": 90, "description": "L1"}, {"top": 90, "bottom": 140}]})))
    .unwrap();
    let layers = rows_of(&out, "Layers");
    // L1: 90 mm in 10 blows → 9 mm/blow; L2: 50 mm in 10 blows → 5 mm/blow
    assert_eq!(f(&layers[0]["DCP index (mm/blow)"]), 9.0);
    assert_eq!(f(&layers[1]["DCP index (mm/blow)"]), 5.0);
    let want = cbr_from_dpi(9.0, "astm").unwrap();
    assert!((f(&layers[0]["CBR (%)"]) - want).abs() <= 1e-3 * want);
    assert_eq!(f(val(&out, "Final depth")), 140.0);
    assert_eq!(f(val(&out, "Total blows")), 20.0);
    // The same readings with the 4.6 kg hammer: DCP index doubled.
    let heavy = rows_of(
        &dcp(&d(json!({"readings": dcp_readings(), "hammer": "4.6"}))).unwrap(),
        "Layers",
    );
    assert_eq!(heavy[0]["Layer"], "Whole test");
    assert_eq!(f(&heavy[0]["DCP index (mm/blow)"]), 14.0); // 140 / 20 × 2
                                                           // Cumulative blows column, no zero row: zero reading entered separately, test surface 50 mm down.
    let cum = dcp(&d(
        json!({"blows_mode": "cumulative", "zero_reading": 100, "start_depth": 50,
        "readings": [{"blows": 5, "reading": 150}, {"blows": 10, "reading": 190}]}),
    ))
    .unwrap();
    let readings = rows_of(&cum, "Readings");
    assert_eq!(f(&readings[0]["From (mm)"]), 50.0);
    assert_eq!(f(&readings[1]["DCP index (mm/blow)"]), 8.0);
    assert!(dcp(&d(
        json!({"readings": [{"blows": 0, "reading": 100}, {"blows": 5, "reading": 90}]})
    ))
    .is_err());
}

fn all_yes() -> Data {
    CHECK_ITEMS
        .iter()
        .map(|(key, _, _, _)| (key.to_string(), json!("yes")))
        .collect()
}

fn jsa() -> Value {
    json!([{"step": "Drilling", "hazard": "Rotating rods", "risk": "high", "control": "Guards"}])
}

fn result_of(extra: Value) -> Value {
    let out = predrill_checklist(&with(&all_yes(), extra)).unwrap();
    val(&out, "Result").clone()
}

#[test]
fn checklist_fit_to_start_rules_and_excavation_slope() {
    assert_eq!(result_of(json!({"jsa": jsa()})), "Fit to start");
    assert_eq!(
        result_of(json!({"housekeeping": "no", "jsa": jsa()})),
        "Fit to start, with actions"
    );
    let out = predrill_checklist(&with(
        &all_yes(),
        json!({"utility_scan": "no", "jsa": jsa()}),
    ))
    .unwrap();
    assert_eq!(val(&out, "Result"), "Not fit to start");
    assert_eq!(
        rows_of(&out, "Items to resolve")[0]["Kind"],
        "Stops the work"
    );
    let mut unanswered = all_yes();
    unanswered.remove("ppe");
    let out = predrill_checklist(&with(&unanswered, json!({"jsa": jsa()}))).unwrap();
    assert_eq!(val(&out, "Result"), "Checklist incomplete");
    // A high-risk JSA step without a control keeps the checklist incomplete.
    assert_eq!(
        result_of(json!({"jsa": [{"step": "Drilling", "risk": "high"}]})),
        "Checklist incomplete"
    );
    // A critical "other" item answered No stops the work.
    let other = json!([{"item": "Gas test in the pit", "answer": "no", "critical": true}]);
    assert_eq!(
        result_of(json!({"other_checks": other, "jsa": jsa()})),
        "Not fit to start"
    );
    // 2.0 m pit in type B soil: 1H:1V (45°), set-back 2.0 m; type C: 1.5H:1V (33.7°), set-back 3.0 m
    let b = predrill_checklist(&with(
        &all_yes(),
        json!({"jsa": jsa(), "excavation_depth": 2.0, "soil_type": "B"}),
    ))
    .unwrap();
    assert_eq!(val(&b, "Maximum slope (H:V)"), "1 : 1");
    assert_eq!(f(val(&b, "Slope angle")), 45.0);
    assert_eq!(f(val(&b, "Set-back of the top edge each side")), 2.0);
    let c = predrill_checklist(&with(
        &all_yes(),
        json!({"jsa": jsa(), "excavation_depth": 2.0, "soil_type": "C"}),
    ))
    .unwrap();
    assert!((f(val(&c, "Slope angle")) - 33.7).abs() <= 0.05);
    assert_eq!(f(val(&c, "Set-back of the top edge each side")), 3.0);
    assert_eq!(
        result_of(json!({"jsa": jsa(), "excavation_depth": 2.0})),
        "Checklist incomplete"
    );
    assert!(predrill_checklist(&Data::new()).is_err());
}
