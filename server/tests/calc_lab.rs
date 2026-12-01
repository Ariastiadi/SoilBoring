//! Laboratory worksheets 05.04–05.18: the calculation tests of `backend/tests/test_calc_lab.py`,
//! checked against the laboratory's example data with the same inputs and expected values.

mod lab_common;

use lab_common::{data, err_of, ex, f, lab_results, rows_of, val};
use serde_json::{json, Value};
use soilboring_server::calc::{lab, lab_ext};

const KGCM2: f64 = 98.0665;

fn ok(result: Result<Value, soilboring_server::calcbase::CalcError>) -> Value {
    result.unwrap_or_else(|e| panic!("calculation failed: {}", e.0))
}

// --------------------------------------------------------------------------- catalogue and examples

#[test]
fn every_example_calculates_and_fills_only_result_fields() {
    let examples = lab_common::examples();
    let results = lab_results();
    let calcs: Vec<(&str, soilboring_server::calc::CalcFn)> = lab::registry()
        .into_iter()
        .chain(lab_ext::registry())
        .collect();
    assert_eq!(calcs.len(), 20);
    for (name, calc) in calcs {
        let key = name.split('.').nth(1).unwrap_or("");
        let mut d = examples[key].as_object().cloned().expect("example");
        if key == "triaxial_cu" {
            d.insert("ring_factor".into(), json!(0.35)); // the template gives no calibration for this ring
        }
        let out = ok(calc(&d));
        assert!(
            out["summary"].as_str().is_some_and(|s| !s.is_empty()),
            "{key}"
        );
        assert!(
            out["values"].as_array().is_some_and(|v| !v.is_empty()),
            "{key}"
        );
        assert!(
            out["method"].as_str().is_some_and(|s| !s.is_empty()),
            "{key}"
        );
        let allowed: Vec<&str> = results[key]
            .as_array()
            .map(|fs| fs.iter().filter_map(|f| f["name"].as_str()).collect())
            .unwrap_or_default();
        for k in out["lab"].as_object().expect("lab").keys() {
            assert!(allowed.contains(&k.as_str()), "{key}: {k}");
        }
    }
}

#[test]
fn out_of_range_lab_values_are_not_copied_into_results() {
    let results = lab_results();
    let spec = results["direct_shear"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut out = json!({"summary": "", "lab": {"c": -3.0, "phi": 25.0, "junk": 1}});
    lab::bound_lab(&mut out, &spec);
    assert_eq!(out["lab"], json!({"phi": 25.0}));
}

// --------------------------------------------------------------------------- 05.04 water content and density

#[test]
fn water_content_and_density() {
    let out = ok(lab::moisture(&ex("moisture", json!({}))));
    assert_approx!(f(&out["lab"]["w"]), 37.66, 0.01);
    assert_approx!(f(&val(&out, "Dry density ρd")), 1.302, 0.001);
    assert_approx!(f(&val(&out, "Bulk density ρ")), 1.792, 0.001);
    assert_approx!(f(&out["lab"]["gamma_bulk"]), 1.792 * 9.81, 0.02);
    let second = ok(lab::moisture(&data(json!({
        "specimens": [{"m_wet": 87.16, "m_dry": 65.09, "m_tare": 32.64, "volume": 35.41}], "gs": 2.65}))));
    assert_approx!(f(&second["lab"]["w"]), 68.01, 0.01);
    assert_approx!(f(&val(&second, "Dry density ρd")), 0.916, 0.001);
    assert_approx!(f(&val(&second, "Bulk density ρ")), 1.540, 0.001);
    assert_approx!(f(&val(&second, "Void ratio e")), 2.65 / 0.9164 - 1.0, 0.002);
    // Water content only: no density, averages ignore nothing.
    let only_w = ok(lab::moisture(&data(json!({
        "specimens": [{"m_wet": 100.27, "m_dry": 82.18, "m_tare": 34.15}, {}]}))));
    assert_eq!(only_w["lab"], json!({"w": 37.66}));
    assert!(err_of(lab::moisture(&data(
        json!({"specimens": [{"m_wet": 10.0}]})
    )))
    .contains("Enter the wet and the dry mass"));
    assert!(err_of(lab::moisture(&data(json!({
        "specimens": [{"m_wet": 10.0, "m_dry": 5.0, "m_tare": 6.0}]}))))
    .contains("dry soil mass must be greater"));
    assert!(
        err_of(lab::moisture(&data(json!({"specimens": []})))).contains("at least one specimen")
    );
}

// --------------------------------------------------------------------------- 05.05 specific gravity

#[test]
fn specific_gravity_and_pycnometer_calibration() {
    let out = ok(lab::specific_gravity(&ex("specific_gravity", json!({}))));
    let g20: Vec<f64> = rows_of(&out, "Determinations")
        .iter()
        .map(|r| f(r.last().expect("cell")))
        .collect();
    assert_eq!(g20.len(), 2);
    assert_approx!(g20[0], 2.6354, 0.0006); // table: 4 digits
    assert_approx!(g20[1], 2.6350, 0.0006);
    assert_approx!(f(&out["lab"]["gs"]), 2.635, 0.001);
    assert_approx!(f(&val(&out, "Standard deviation of Vp")), 0.0549, 0.0002);
    assert!(out["notes"].as_array().expect("notes").iter().any(|n| n
        .as_str()
        .is_some_and(|s| s.contains("repeat the calibration"))));
    let second = ok(lab::specific_gravity(&data(json!({"determinations": [
        {"temp": 26.0, "m_ps": 52.854, "m_p": 42.612, "m_pw": 98.119, "m_pws": 104.465},
        {"temp": 26.0, "m_ps": 55.328, "m_p": 45.291, "m_pw": 102.692, "m_pws": 108.906}]}))));
    assert_approx!(f(&second["lab"]["gs"]), 2.623, 0.001);
    // Pycnometer + water from the calibrated volume when it was not weighed.
    let cal = data(json!({
        "determinations": [{"pycnometer_no": "1", "temp": 25.0, "m_ps": 55.68, "m_p": 45.68, "m_pws": 109.3}],
        "calibration": [{"pycnometer_no": "1", "temp": 25.0, "m_p": 45.68, "m_pw": 103.0}]}));
    let expected = 10.0 / (10.0 + 103.0 - 109.3) * lab::water_density(25.0).expect("25 °C")
        / lab::water_density(20.0).expect("20 °C");
    assert_approx!(
        f(&ok(lab::specific_gravity(&cal))["lab"]["gs"]),
        expected,
        0.001
    );
    assert!(
        err_of(lab::specific_gravity(&data(json!({"determinations": [
        {"m_ps": 60.0, "m_p": 40.0, "m_pw": 90.0, "m_pws": 102.0}]}))))
        .contains("Temperature is required")
    );
    assert!(
        err_of(lab::specific_gravity(&data(json!({"determinations": [
        {"temp": 50.0, "m_ps": 60.0, "m_p": 40.0, "m_pw": 90.0, "m_pws": 102.0}]}))))
        .contains("between 15 and 35")
    );
}

// --------------------------------------------------------------------------- 05.06 grain size

fn hydro_row(out: &Value, t: f64) -> Vec<Value> {
    rows_of(out, "Hydrometer analysis")
        .into_iter()
        .rev() // {r[0]: r}: the last row with that time wins
        .find(|r| f(&r[0]) == t)
        .unwrap_or_else(|| panic!("no hydrometer row at {t}"))
}

#[test]
fn grain_size_template_method_matches_the_laboratory() {
    let out = ok(lab::grain_size(&ex(
        "grain_size",
        json!({"hydro_method": "template"}),
    )));
    let sieve = rows_of(&out, "Sieve analysis");
    let passing = |opening: f64| {
        sieve
            .iter()
            .rev()
            .find(|r| f(&r[1]) == opening)
            .map(|r| f(r.last().expect("cell")))
            .expect("sieve")
    };
    assert_approx!(passing(0.297), 99.84, 0.01);
    assert_approx!(passing(0.149), 98.78, 0.01);
    assert_approx!(passing(0.074), 96.26, 0.01);
    // columns: time, temp, R, R + k, L, K, D, P
    let h = hydro_row(&out, 0.5);
    assert_approx!(f(&h[4]), 9.162, 0.002);
    assert_approx!(f(&h[5]), 0.012655, 0.00001);
    assert_approx!(f(&h[6]), 0.05417, 0.00002);
    assert_approx!(f(&h[7]), 83.90, 0.01);
    let h = hydro_row(&out, 15.0);
    assert_approx!(f(&h[4]), 12.077, 0.01);
    assert_approx!(f(&h[6]), 0.01135, 0.00002);
    assert_approx!(f(&h[7]), 48.4, 0.05);
    let h = hydro_row(&out, 1440.0);
    assert_approx!(f(&h[4]), 14.78, 0.01);
    assert_approx!(f(&h[6]), 0.00128, 0.00001);
    assert_approx!(f(&h[7]), 16.13, 0.01);
    let l = &out["lab"];
    assert_eq!(f(&l["gravel"]), 0.0);
    assert_approx!(f(&l["fines"]), 96.31, 0.05);
    assert_approx!(
        f(&l["gravel"]) + f(&l["sand"]) + f(&l["silt"]) + f(&l["clay"]),
        100.0,
        0.05
    );
    assert_eq!(out["charts"][0]["x"]["log"], json!(true));
    assert_eq!(out["charts"][0]["x"]["reverse"], json!(true));
}

#[test]
fn grain_size_astm_method_and_classification() {
    let out = ok(lab::grain_size(&ex(
        "grain_size",
        json!({"ll": 27.0, "pi": 11.2}),
    )));
    let h = hydro_row(&out, 0.5);
    // ASTM D422: percent finer from R − composite (0.003) + k; depth from R + Cm (0.0005) with Table 2.
    assert_approx!(f(&h[2]), 1.029);
    assert_approx!(f(&h[7]), 2.63 / 1.63 * 2000.0 * 0.0269, 0.01);
    assert_approx!(f(&h[4]), 16.295 - 264.5 * 0.0295, 0.002);
    // Without Cm the typical 0.0005 is used and said so; 152H uses its own scale.
    let out2 = ok(lab::grain_size(&ex(
        "grain_size",
        json!({"meniscus": null}),
    )));
    assert_approx!(f(&hydro_row(&out2, 0.5)[4]), f(&h[4]));
    assert!(out2["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .any(|n| n.as_str().is_some_and(|s| s.contains("Meniscus"))));
    assert_eq!(out["lab"]["uscs"], json!("CL"));
    // Sieve-only analysis of a sand, no fine specimen: cumulative on the whole sample.
    let sand = data(json!({"m_dry_total": 1000.0, "sieves": [
        {"opening": 4.75, "retained": 20.0}, {"opening": 2.0, "retained": 180.0}, {"opening": 0.85, "retained": 300.0},
        {"opening": 0.425, "retained": 250.0}, {"opening": 0.25, "retained": 150.0}, {"opening": 0.15, "retained": 60.0},
        {"opening": 0.075, "retained": 30.0}]}));
    let res = ok(lab::grain_size(&sand));
    assert_approx!(f(&res["lab"]["fines"]), 1.0);
    assert_approx!(f(&res["lab"]["gravel"]), 2.0);
    assert!(!res["lab"]["d10"].is_null());
    let (cu, d60, d10) = (
        f(&res["lab"]["cu"]),
        f(&res["lab"]["d60"]),
        f(&res["lab"]["d10"]),
    );
    assert!((cu - d60 / d10).abs() <= 0.01 * (d60 / d10));
    assert!(["SP", "SW"].contains(&res["lab"]["uscs"].as_str().unwrap_or("")));
    assert!(err_of(lab::grain_size(&data(json!({})))).contains("at least one sieve"));
    assert!(
        err_of(lab::grain_size(&ex("grain_size", json!({"gs": null}))))
            .contains("Specific gravity")
    );
    assert!(err_of(lab::grain_size(&data(json!({
        "m_dry_total": 10.0, "sieves": [{"opening": 4.75, "retained": 20.0}]}))))
    .contains("exceed the dry mass"));
}

#[test]
fn uscs_symbols() {
    let u = |fines: f64, sand: f64, gravel: f64, ll: Option<f64>, pi: Option<f64>| {
        lab::uscs_symbol(fines, sand, gravel, ll, pi, None, None)
    };
    let ug =
        |fines: f64, sand: f64, gravel: f64, ll: Option<f64>, pi: Option<f64>, cu: f64, cc: f64| {
            lab::uscs_symbol(fines, sand, gravel, ll, pi, Some(cu), Some(cc))
        };
    assert_eq!(u(80.0, 15.0, 5.0, Some(45.0), Some(25.0)), "CL");
    assert_eq!(u(80.0, 15.0, 5.0, Some(60.0), Some(35.0)), "CH");
    assert_eq!(u(80.0, 15.0, 5.0, Some(40.0), Some(5.0)), "ML"); // below the A-line
    assert_eq!(u(80.0, 15.0, 5.0, Some(60.0), Some(10.0)), "MH");
    assert_eq!(u(80.0, 15.0, 5.0, Some(22.0), Some(5.0)), "CL-ML");
    assert_eq!(u(80.0, 15.0, 5.0, None, Some(0.0)), "ML"); // non-plastic
    assert_eq!(u(80.0, 15.0, 5.0, None, None), "");
    assert_eq!(ug(3.0, 90.0, 7.0, None, None, 8.0, 1.5), "SW");
    assert_eq!(ug(3.0, 90.0, 7.0, None, None, 3.0, 1.0), "SP");
    assert_eq!(ug(3.0, 30.0, 67.0, None, None, 5.0, 2.0), "GW");
    assert_eq!(u(20.0, 70.0, 10.0, Some(30.0), Some(3.0)), "SM");
    assert_eq!(u(20.0, 70.0, 10.0, Some(35.0), Some(15.0)), "SC");
    assert_eq!(u(20.0, 70.0, 10.0, Some(22.0), Some(5.0)), "SC-SM");
    assert_eq!(
        ug(8.0, 80.0, 12.0, Some(30.0), Some(2.0), 3.0, 1.0),
        "SP-SM"
    );
    assert_eq!(
        ug(8.0, 80.0, 12.0, Some(35.0), Some(15.0), 7.0, 2.0),
        "SW-SC"
    );
    assert_eq!(u(30.0, 20.0, 50.0, Some(40.0), Some(20.0)), "GC");
    assert_eq!(lab::plasticity_symbol(27.0, 11.2), "CL");
}

// --------------------------------------------------------------------------- 05.07 Atterberg limits

#[test]
fn atterberg_limits() {
    let out = ok(lab::atterberg(&ex("atterberg", json!({}))));
    let l = out["lab"].as_object().expect("lab");
    assert_eq!(l.len(), 3);
    assert_approx!(f(&l["ll"]), 27.00, 0.01);
    assert_approx!(f(&l["pl"]), 15.80, 0.01);
    assert_approx!(f(&l["pi"]), 11.20, 0.01);
    let ws: Vec<f64> = rows_of(&out, "Trials")
        .iter()
        .filter(|r| r[0] == "LL")
        .map(|r| f(&r[3]))
        .collect();
    let want = [29.20, 27.55, 26.34, 26.01];
    assert_eq!(ws.len(), want.len());
    for (w, e) in ws.iter().zip(want) {
        assert_approx!(*w, e, 0.01);
    }
    assert_approx!(f(&val(&out, "Flow index")), 4.44, 0.01);
    assert_eq!(val(&out, "Plasticity chart"), json!("CL"));
    assert_approx!(f(&val(&out, "A-line PI at this LL")), 0.73 * 7.0, 0.02);
    assert_eq!(val(&out, "Plasticity"), json!("Medium plasticity"));
    assert_approx!(
        f(&val(&out, "Liquidity index LI")),
        (28.6 - 15.8) / 11.2,
        0.01
    );
    let titles: Vec<&str> = out["charts"]
        .as_array()
        .expect("charts")
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert_eq!(titles, ["Flow curve", "Plasticity chart"]);
    assert_eq!(out["charts"][0]["x"]["log"], json!(true));
    let np = ok(lab::atterberg(&ex(
        "atterberg",
        json!({"pl_trials": [], "non_plastic": true}),
    )));
    assert_eq!(np["lab"].as_object().expect("lab").len(), 2);
    assert_approx!(f(&np["lab"]["ll"]), 27.0, 0.01);
    assert_eq!(np["lab"]["pi"], json!(0.0));
    assert_eq!(val(&np, "Plastic limit PL"), json!("NP"));
    let one = ok(lab::atterberg(&data(json!({
        "ll_trials": [{"blows": 25.0, "m_wet": 30.0, "m_dry": 25.0, "m_tare": 5.0}]}))));
    assert_approx!(f(&one["lab"]["ll"]), 25.0);
    assert!(err_of(lab::atterberg(&data(json!({"ll_trials": []})))).contains("liquid limit trial"));
}

// --------------------------------------------------------------------------- 05.08 compaction

fn column(rows: &[Vec<Value>], i: usize) -> Vec<f64> {
    rows.iter().map(|r| f(&r[i])).collect()
}

fn assert_all_approx(actual: &[f64], expected: &[f64], tol: f64) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() <= tol, "{actual:?} vs {expected:?}");
    }
}

#[test]
fn proctor_compaction() {
    let out = ok(lab::compaction(&ex("compaction", json!({}))));
    let pts = rows_of(&out, "Compaction points");
    assert_all_approx(&column(&pts, 1), &[10.45, 13.13, 15.73, 18.32, 20.69], 0.01);
    assert_all_approx(
        &column(&pts, 3),
        &[1.6889, 1.7707, 1.7951, 1.7262, 1.6053],
        0.001,
    );
    assert_all_approx(
        &column(&pts, 4),
        &[2.0632, 1.9549, 1.8605, 1.7750, 1.7033],
        0.001,
    );
    assert_approx!(f(&out["lab"]["omc"]), 14.99, 0.02);
    assert_approx!(f(&out["lab"]["mdd"]), 1.792, 0.001);
    assert_approx!(f(&val(&out, "95 % of MDD")), 0.95 * 1.792, 0.002);
    let para = ok(lab::compaction(&ex(
        "compaction",
        json!({"curve_fit": "parabola"}),
    )));
    assert_approx!(f(&para["lab"]["omc"]), 15.0, 0.6);
    assert_approx!(f(&para["lab"]["mdd"]), 1.795, 0.01);
    let manual = ok(lab::compaction(&ex(
        "compaction",
        json!({"mdd_manual": 1.797, "omc_manual": 14.89}),
    )));
    assert_eq!(manual["lab"], json!({"mdd": 1.797, "omc": 14.89}));
    let two: Vec<Value> = ex("compaction", json!({}))["points"]
        .as_array()
        .expect("points")[..2]
        .to_vec();
    assert!(
        err_of(lab::compaction(&ex("compaction", json!({"points": two}))))
            .contains("three compaction points")
    );
    assert!(err_of(lab::compaction(&ex(
        "compaction",
        json!({"mold_volume": null})
    )))
    .contains("Mold volume"));
}

// --------------------------------------------------------------------------- 05.09 CBR

#[test]
fn cbr_specimens_rules_swell_and_design_value() {
    let out = ok(lab::cbr_lab(&ex("cbr_lab", json!({}))));
    let spec = rows_of(&out, "Specimens");
    assert_all_approx(&column(&spec, 3), &[1.4263, 1.6267, 1.7325], 0.001);
    assert_all_approx(&column(&spec, 2), &[22.42, 21.64, 19.44], 0.01);
    assert_all_approx(&column(&spec, 4), &[0.68, 3.50, 8.22], 0.01);
    assert_all_approx(&column(&spec, 5), &[0.60, 3.37, 10.14], 0.01);
    // ASTM rule: 2.54 mm value unless the 5.08 mm value is higher.
    assert_all_approx(&column(&spec, 6), &[0.68, 3.50, 10.14], 0.01);
    assert_all_approx(&column(&spec, 7), &[4.0, 6.02, 1.4], 0.01);
    assert!(spec.iter().all(|r| f(&r[8]) == 0.0)); // no concave-up start in these curves
    let comp = rows_of(&out, "Compaction points");
    assert_all_approx(
        &column(&comp, 1),
        &[11.97, 14.46, 16.99, 19.47, 22.07],
        0.01,
    );
    assert_approx!(f(&out["lab"]["omc"]), 16.56, 0.02);
    assert_approx!(f(&out["lab"]["mdd"]), 1.776, 0.001);
    let target = 0.95 * 1.776;
    assert_approx!(f(&val(&out, "Target dry density")), target, 0.002);
    let design = 3.50 + (10.14 - 3.50) * (target - 1.6267) / (1.7325 - 1.6267);
    assert_approx!(f(&out["lab"]["cbr"]), design, 0.15);
    assert_eq!(out["lab"]["condition"], json!("soaked"));
    let avg = ok(lab::cbr_lab(&ex("cbr_lab", json!({"cbr_rule": "average"}))));
    assert_all_approx(
        &column(&rows_of(&avg, "Specimens"), 6),
        &[0.64, 3.44, 9.18],
        0.01,
    );
    let low = ok(lab::cbr_lab(&ex("cbr_lab", json!({"cbr_rule": "min"}))));
    assert_all_approx(
        &column(&rows_of(&low, "Specimens"), 6),
        &[0.60, 3.37, 8.22],
        0.01,
    );
    // The same ring factor in newtons gives the same CBR.
    let si = ok(lab::cbr_lab(&ex(
        "cbr_lab",
        json!({"ring_factor": 3.38 * 4.4482216 / 1000.0, "ring_unit": "kN"}),
    )));
    assert_eq!(column(&rows_of(&si, "Specimens"), 4), column(&spec, 4));
    let titles: Vec<&str> = out["charts"]
        .as_array()
        .expect("charts")
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert_eq!(
        titles[..3],
        [
            "Load–penetration curves",
            "CBR versus dry density",
            "Swell during soaking"
        ]
    );
}

fn concave() -> Value {
    let pts = [
        (0.0, 0.0),
        (0.025, 2.0),
        (0.05, 10.0),
        (0.075, 22.0),
        (0.1, 32.0),
        (0.15, 48.0),
        (0.2, 60.0),
        (0.3, 75.0),
    ];
    Value::Array(
        pts.iter()
            .map(|(p, d)| json!({"pen": p, "load_1": d}))
            .collect(),
    )
}

#[test]
fn cbr_origin_correction_and_errors() {
    let out = ok(lab::cbr_lab(&data(
        json!({"penetration": concave(), "ring_factor": 3.38}),
    )));
    let shift = f(&rows_of(&out, "Specimens")[0][8]);
    assert_approx!(shift, (0.05 - 10.0 / ((22.0 - 10.0) / 0.025)) * 25.4, 0.01);
    let manual = ok(lab::cbr_lab(&data(json!({
        "penetration": concave(), "ring_factor": 3.38, "specimens": [{"zero_corr": 0.0}]}))));
    assert_eq!(f(&rows_of(&manual, "Specimens")[0][8]), 0.0);
    assert!(f(&rows_of(&out, "Specimens")[0][4]) > f(&rows_of(&manual, "Specimens")[0][4]));
    assert!(
        err_of(lab::cbr_lab(&data(json!({"ring_factor": 3.38})))).contains("penetration readings")
    );
    let first3: Vec<Value> = concave().as_array().expect("rows")[..3].to_vec();
    assert!(err_of(lab::cbr_lab(&data(
        json!({"penetration": first3, "ring_factor": 3.38})
    )))
    .contains("reach 2.54 mm"));
    assert!(err_of(lab::cbr_lab(&data(
        json!({"penetration": concave(), "ring_factor": 0.0})
    )))
    .contains("ring factor must be greater"));
}

// --------------------------------------------------------------------------- 05.10 UCS

#[test]
fn unconfined_compression() {
    let out = ok(lab::ucs(&ex("ucs", json!({}))));
    assert_approx!(f(&val(&out, "Initial area A0")), 19.635, 0.001);
    assert_approx!(f(&out["lab"]["qu"]), 1.084 * KGCM2, 0.1);
    assert_approx!(f(&val(&out, "qu")), 1.084, 0.001);
    assert_approx!(f(&out["lab"]["strain"]), 3.5);
    assert_approx!(f(&val(&out, "Remolded strength qu,r")), 0.630 * KGCM2, 0.1);
    assert_approx!(f(&out["lab"]["st"]), 1.72, 0.01);
    assert_approx!(f(&out["lab"]["su"]), 0.542 * KGCM2, 0.1);
    assert_approx!(f(&val(&out, "Water content w")), 90.20, 0.01);
    assert_approx!(f(&val(&out, "Bulk density ρ")), 1.477, 0.001);
    assert_approx!(f(&val(&out, "Dry density ρd")), 0.777, 0.001);
    assert_eq!(val(&out, "Consistency"), json!("Stiff"));
    // Deformation entered as 0.01 mm dial divisions gives the same result.
    let readings: Vec<Value> = ex("ucs", json!({}))["readings"]
        .as_array()
        .expect("readings")
        .iter()
        .map(|r| {
            let mut r = r.as_object().cloned().expect("row");
            let d = f(&r["deformation"]) * 100.0;
            r.insert("deformation".into(), json!(d));
            Value::Object(r)
        })
        .collect();
    let divisions = ok(lab::ucs(&ex(
        "ucs",
        json!({"readings": readings, "axial_unit": "0.01mm"}),
    )));
    assert_eq!(divisions["lab"], out["lab"]);
    assert!(
        err_of(lab::ucs(&ex("ucs", json!({"diameter": null})))).contains("Diameter is required")
    );
    assert!(err_of(lab::ucs(&ex(
        "ucs",
        json!({"readings": [{"deformation": 0.2, "dial_remolded": 3.0}]})
    )))
    .contains("undisturbed specimen"));
}

// --------------------------------------------------------------------------- 05.11 / 05.12 triaxial

#[test]
fn uu_triaxial() {
    let out = ok(lab::triaxial(&ex("triaxial", json!({}))));
    let spec = rows_of(&out, "Specimens");
    let dev: Vec<f64> = column(&spec, 2).iter().map(|v| v / KGCM2).collect();
    assert_all_approx(&dev, &[2.364, 2.808, 3.417], 0.002);
    let eps = column(&spec, 3);
    for (a, e) in eps.iter().zip([11.0, 11.0, 10.0]) {
        assert_approx!(*a, e);
    }
    assert_all_approx(&column(&spec, 6), &[48.00, 48.68, 51.55], 0.01);
    assert_all_approx(&column(&spec, 7), &[1.700, 1.701, 1.707], 0.001);
    assert_eq!(out["lab"]["test"], json!("UU"));
    assert_approx!(f(&out["lab"]["c"]) / KGCM2, 0.860, 0.002);
    assert_approx!(f(&out["lab"]["phi"]), 10.2, 0.05);
    assert_approx!(f(&out["lab"]["cu"]) / KGCM2, 1.431, 0.002);
    let mohr = out["charts"]
        .as_array()
        .expect("charts")
        .iter()
        .find(|c| c["title"] == "Mohr circles")
        .expect("Mohr chart");
    let series = mohr["series"].as_array().expect("series");
    assert_eq!(series.len(), 4);
    assert_eq!(series[3]["name"], json!("Failure envelope"));
    let mut in_kpa = ex("triaxial", json!({"stress_unit": "kpa"}));
    if let Some(Value::Array(specs)) = in_kpa.get_mut("specimens") {
        for s in specs.iter_mut() {
            let cp = f(&s["cell_pressure"]) * KGCM2;
            s["cell_pressure"] = json!(cp);
        }
    }
    assert_eq!(ok(lab::triaxial(&in_kpa))["lab"], out["lab"]);
    assert!(err_of(lab::triaxial(&ex(
        "triaxial",
        json!({"specimens": [{"height": 10.0, "diameter": 5.0}]})
    )))
    .contains("Cell pressure is required"));
}

#[test]
fn cu_triaxial_needs_the_ring_factor_and_gives_total_and_effective_strength() {
    assert!(err_of(lab::triaxial_cu(&ex("triaxial_cu", json!({}))))
        .contains("Proving ring factor is required"));
    let out = ok(lab::triaxial_cu(&ex(
        "triaxial_cu",
        json!({"ring_factor": 0.35}),
    )));
    let fail = rows_of(&out, "Failure");
    // Specimen 2 by hand: consolidated length and area, peak load 111 divisions.
    let pi = std::f64::consts::PI;
    let ev = 14.0 / (pi * 25.0 / 4.0 * 10.0);
    let (lc, ac) = (
        100.0 * (1.0 - ev / 3.0),
        pi * 25.0 / 4.0 * (1.0 - 2.0 * ev / 3.0),
    );
    let best = (950..=1500)
        .step_by(50)
        .map(|a| 111.0 * 0.35 * 9.80665 / (ac / (1.0 - a as f64 / 100.0 / lc)) * 10.0)
        .fold(f64::MIN, f64::max);
    assert_approx!(f(&fail[1][4]), best, 0.2);
    assert_approx!(f(&fail[1][5]), (2.9 - 2.74) * KGCM2, 0.2); // σ3' = cell − u
    let l = out["lab"].as_object().expect("lab");
    let mut keys: Vec<&str> = l.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["c", "c_eff", "phi", "phi_eff"]);
    assert!(0.0 <= f(&l["phi"]) && f(&l["phi"]) < f(&l["phi_eff"]) && f(&l["phi_eff"]) < 60.0);
    assert!(f(&l["c"]) >= 0.0 && f(&l["c_eff"]) >= 0.0);
    let ratio = ok(lab::triaxial_cu(&ex(
        "triaxial_cu",
        json!({"ring_factor": 0.35, "failure": "max_ratio"}),
    )));
    let mut rkeys: Vec<&str> = ratio["lab"]
        .as_object()
        .expect("lab")
        .keys()
        .map(String::as_str)
        .collect();
    rkeys.sort_unstable();
    assert_eq!(rkeys, keys);
    let no_u: Vec<Value> = ex("triaxial_cu", json!({}))["readings"]
        .as_array()
        .expect("readings")
        .iter()
        .map(|r| {
            Value::Object(
                r.as_object()
                    .expect("row")
                    .iter()
                    .filter(|(k, _)| !k.starts_with("u_"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            )
        })
        .collect();
    assert!(err_of(lab::triaxial_cu(&ex(
        "triaxial_cu",
        json!({"ring_factor": 0.35, "readings": no_u})
    )))
    .contains("pore pressure readings"));
}

#[test]
fn strength_fit_edge_cases() {
    let fit = lab::strength_fit(&[(100.0, 60.0), (200.0, 110.0), (300.0, 160.0)]).expect("fit");
    assert_approx!(fit.phi, 0.5f64.asin().to_degrees());
    assert_approx!(fit.c, 10.0 / 30f64.to_radians().cos());
    let flat = lab::strength_fit(&[(100.0, 60.0), (200.0, 55.0)]).expect("flat");
    assert_eq!(flat.phi, 0.0);
    assert_approx!(flat.c, 57.5);
    let origin = lab::strength_fit(&[(100.0, 40.0), (200.0, 90.0)]).expect("origin");
    assert_eq!(origin.c, 0.0);
    assert_eq!(origin.case, "origin");
    let bad = lab::strength_fit(&[(100.0, 10.0), (110.0, 30.0)]);
    assert!(bad.is_err_and(|e| e.0.contains("valid strength envelope")));
}

// --------------------------------------------------------------------------- 05.13 direct shear

#[test]
fn direct_shear_standard_and_template_conversion() {
    let out = ok(lab::direct_shear(&ex("direct_shear", json!({}))));
    let spec = rows_of(&out, "Specimens");
    assert_all_approx(&column(&spec, 2), &[36.22, 52.87], 0.01);
    assert_eq!(column(&spec, 3), [4.8, 5.7]); // first reading at the peak
    assert_all_approx(&column(&spec, 5), &[51.30, 52.64], 0.01);
    assert_all_approx(&column(&spec, 6), &[1.682, 1.722], 0.001);
    assert_approx!(f(&out["lab"]["c"]), 19.56, 0.06);
    assert_approx!(f(&out["lab"]["phi"]), 18.76, 0.06);
    let tpl = ok(lab::direct_shear(&ex(
        "direct_shear",
        json!({"conversion": "template"}),
    )));
    let trows = rows_of(&tpl, "Specimens");
    assert_all_approx(&column(&trows, 2), &[37.67, 54.99], 0.01);
    assert_approx!(f(&trows[0][1]), 49.05, 0.06);
    assert_approx!(f(&trows[1][1]), 98.1);
    assert!(tpl["notes"].as_array().expect("notes").iter().any(|n| n
        .as_str()
        .is_some_and(|s| s.contains("Template conversion"))));
    let one: Vec<Value> = ex("direct_shear", json!({}))["specimens"]
        .as_array()
        .expect("specimens")[..1]
        .to_vec();
    assert!(err_of(lab::direct_shear(&ex(
        "direct_shear",
        json!({"specimens": one})
    )))
    .contains("different normal stresses"));
    assert!(err_of(lab::direct_shear(&ex(
        "direct_shear",
        json!({"specimens": [{"area": 28.27}, {"area": 28.27}]})
    )))
    .contains("Normal stress is required"));
}

// --------------------------------------------------------------------------- 05.14 consolidation

#[test]
fn consolidation() {
    let out = ok(lab::consolidation(&ex("consolidation", json!({}))));
    assert_approx!(f(&val(&out, "Height of solids Hs")), 7.3462, 0.0002);
    assert_approx!(f(&out["lab"]["e0"]), 1.6966, 0.0002);
    let inc = rows_of(&out, "Load increments");
    assert_all_approx(
        &column(&inc[..8], 3),
        &[
            1.6927, 1.6780, 1.6384, 1.5609, 1.4507, 1.3132, 1.1659, 1.0106,
        ],
        0.0006,
    ); // table: 4 digits
    assert_all_approx(
        &column(&inc[8..], 3),
        &[1.0771, 1.1487, 1.2218, 1.2491],
        0.0006,
    );
    assert_all_approx(
        &column(&inc[..8], 4),
        &[
            0.98977, 0.98635, 0.97637, 0.95487, 0.9204, 0.8749, 0.8226, 0.76702,
        ],
        0.0002,
    );
    assert_approx!(f(&out["lab"]["cc"]), 0.516, 0.001);
    assert_approx!(f(&out["lab"]["cr"]), 0.120, 0.001);
    assert_approx!(f(&out["lab"]["pc"]) / KGCM2, 0.44, 0.02);
    assert_approx!(f(&val(&out, "Initial water content w0")), 64.18, 0.01);
    assert_approx!(f(&val(&out, "Final water content wf")), 65.76, 0.01);
    assert_approx!(f(&val(&out, "Initial bulk density ρ0")), 1.632, 0.001);
    assert_approx!(f(&val(&out, "Initial dry density ρd0")), 0.994, 0.001);
    // cv for the summary: first increment above σ'p (0.8 kg/cm², entered cv), in m²/year.
    let cv = f(&out["lab"]["cv"]);
    assert!((cv - 0.0003742 * 3153.6).abs() <= 0.01 * 0.0003742 * 3153.6);
    let with_ocr = ok(lab::consolidation(&ex(
        "consolidation",
        json!({"sigma_v0": 0.2}),
    )));
    assert_approx!(
        f(&val(&with_ocr, "Overconsolidation ratio OCR")),
        f(&out["lab"]["pc"]) / (0.2 * KGCM2),
        0.02
    );
    let manual = ok(lab::consolidation(&ex(
        "consolidation",
        json!({"pc_manual": 0.5}),
    )));
    assert_approx!(f(&manual["lab"]["pc"]), 0.5 * KGCM2, 0.1);
    // Without an entered cv the time readings give it (Taylor, double drainage).
    let incs: Vec<Value> = ex("consolidation", json!({}))["increments"]
        .as_array()
        .expect("increments")
        .iter()
        .map(|r| {
            let mut r = r.as_object().cloned().expect("row");
            r.insert("cv".into(), Value::Null);
            Value::Object(r)
        })
        .collect();
    let timed = ok(lab::consolidation(&ex(
        "consolidation",
        json!({"increments": incs}),
    )));
    let row = rows_of(&timed, "Load increments")
        .into_iter()
        .find(|r| (f(&r[0]) - 0.8 * KGCM2).abs() <= 0.1)
        .expect("0.8 kg/cm² row");
    assert_approx!(f(&row[7]), 23.4, 0.2);
    let want = 0.848 * 0.9204f64.powi(2) / (23.37 * 60.0);
    assert!((f(&row[8]) - want).abs() <= 0.02 * want);
    assert!(err_of(lab::consolidation(&ex(
        "consolidation",
        json!({"gs": null})
    )))
    .contains("Specific gravity Gs is required"));
    assert!(err_of(lab::consolidation(&ex(
        "consolidation",
        json!({"increments": []})
    )))
    .contains("load increments"));
}

#[test]
fn time_curve_fitting() {
    let t = [
        0.0, 0.1, 0.1667, 0.25, 0.5, 1.0, 2.25, 4.0, 6.25, 9.0, 12.25, 16.0, 20.25, 25.0, 36.0,
        64.0, 100.0, 196.0, 400.0,
    ];
    let d = [
        1.163, 1.216, 1.223, 1.23, 1.245, 1.265, 1.296, 1.343, 1.383, 1.418, 1.45, 1.475, 1.498,
        1.518, 1.549, 1.597, 1.634, 1.69, 1.737,
    ];
    let tay = lab::taylor_t90(&t, &d).expect("fit").expect("t90");
    assert_approx!(tay.t, 23.4, 0.2);
    assert_approx!(tay.d0, 1.1875, 0.001);
    let cas = lab::casagrande_t50(&t, &d).expect("fit").expect("t50");
    assert_approx!(cas.t, 7.5, 0.1);
    // Settlement read as a decreasing dial gives the same times.
    let flipped: Vec<f64> = d.iter().map(|x| 10.0 - x).collect();
    assert_approx!(
        lab::taylor_t90(&t, &flipped).expect("fit").expect("t90").t,
        tay.t
    );
    assert_approx!(
        lab::casagrande_t50(&t, &flipped)
            .expect("fit")
            .expect("t50")
            .t,
        cas.t
    );
    assert_eq!(lab::taylor_t90(&[1.0, 2.0], &[1.0, 1.1]), Ok(None));
}

// --------------------------------------------------------------------------- 05.15 swelling

#[test]
fn swelling() {
    let out = ok(lab::swelling(&ex("swelling", json!({}))));
    assert_approx!(f(&val(&out, "Height of solids Hs")), 11.8123, 0.0002);
    assert_approx!(f(&val(&out, "Height before wetting h1")), 20.076, 0.001);
    assert_approx!(f(&val(&out, "Height after wetting h2")), 20.332, 0.001);
    assert_approx!(f(&out["lab"]["swell"]), 1.275, 0.002);
    assert_approx!(f(&out["lab"]["swell_pressure"]), 73.6, 0.3);
    let steps = rows_of(&out, "Load steps");
    assert_all_approx(
        &column(&steps, 5),
        &[
            0.7016, 0.7008, 0.6996, 0.7213, 0.7196, 0.7125, 0.6978, 0.6743,
        ],
        0.0002,
    );
    assert_approx!(f(&steps[2][4]), 0.024 / 20.1 * 100.0, 0.001); // strain over H0, not 20 mm
    assert_approx!(f(&val(&out, "Initial water content")), 30.60, 0.01);
    assert_approx!(f(&val(&out, "Final water content")), 31.04, 0.01);
    assert_approx!(f(&val(&out, "Initial bulk density")), 1.911, 0.001);
    assert_approx!(f(&val(&out, "Final bulk density")), 1.949, 0.001);
    let titles: Vec<&str> = out["charts"]
        .as_array()
        .expect("charts")
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert_eq!(titles, ["Void ratio versus stress", "Swell versus time"]);
    let no_phase: Vec<Value> = ex("swelling", json!({}))["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .map(|r| {
            let mut r = r.as_object().cloned().expect("row");
            r.insert("phase".into(), json!("load"));
            Value::Object(r)
        })
        .collect();
    assert!(
        err_of(lab::swelling(&ex("swelling", json!({"steps": no_phase}))))
            .contains("before wetting")
    );
}

// --------------------------------------------------------------------------- 05.16 – 05.18 aggregate and rock

#[test]
fn los_angeles_abrasion() {
    let out = ok(lab::la_abrasion(&ex("la_abrasion", json!({}))));
    assert_approx!(f(&rows_of(&out, "Trials")[0][1]), 5073.0);
    assert_approx!(f(&out["lab"]["loss"]), 29.15, 0.01);
    let notes = |o: &Value| -> Vec<String> {
        o["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .filter_map(|n| n.as_str().map(String::from))
            .collect()
    };
    assert!(notes(&out)
        .contains(&"The total mass differs from the mass required by the grading.".to_string()));
    let mut two = ex("la_abrasion", json!({"retained_2": 3700.0}));
    if let Some(Value::Array(fr)) = two.get_mut("fractions") {
        for r in fr.iter_mut() {
            r["mass_2"] = json!(1250.0);
        }
    }
    assert_approx!(
        f(&ok(lab::la_abrasion(&two))["lab"]["loss"]),
        (29.154 + 26.0) / 2.0,
        0.01
    );
    let b = ok(lab::la_abrasion(&ex(
        "la_abrasion",
        json!({"grading": "B"}),
    )));
    assert!(notes(&b).contains(&"The size fractions do not match the chosen grading.".to_string()));
    assert!(err_of(lab::la_abrasion(&ex(
        "la_abrasion",
        json!({"retained_1": null})
    )))
    .contains("No. 12"));
}

#[test]
fn sulfate_soundness() {
    assert_approx!(
        f(&ok(lab::soundness(&ex("soundness", json!({}))))["lab"]["loss"]),
        20.44,
        0.01
    );
    let coarse: Vec<Value> = [
        (36.39, 1046.0, 1027.13),
        (18.12, 521.0, 481.09),
        (23.36, 671.5, 514.85),
        (11.58, 333.0, 193.96),
        (10.54, 303.0, 214.9),
    ]
    .iter()
    .map(|(g, b, a)| json!({"grading": g, "mass_before": b, "mass_after": a}))
    .collect();
    let out = ok(lab::soundness(&data(
        json!({"aggregate": "coarse", "fractions": coarse}),
    )));
    assert_approx!(f(&out["lab"]["loss"]), 15.39, 0.01);
    // A fraction that was not tested takes the average loss of its neighbours.
    let gap = data(
        json!({"fractions": [{"grading": 50.0, "mass_before": 100.0, "mass_after": 90.0}, {"grading": 4.0},
                                        {"grading": 46.0, "mass_before": 100.0, "mass_after": 70.0}]}),
    );
    assert_approx!(
        f(&ok(lab::soundness(&gap))["lab"]["loss"]),
        5.0 + 0.8 + 13.8
    );
    assert!(err_of(lab::soundness(&data(json!({
        "fractions": [{"grading": 50.0, "mass_before": 100.0, "mass_after": 120.0}]}))))
    .contains("must not exceed"));
}

#[test]
fn slake_durability() {
    let out = ok(lab::slake_durability(&ex("slake_durability", json!({}))));
    assert_approx!(f(&out["lab"]["w"]), 15.96, 0.01);
    assert_approx!(f(&val(&out, "Slake durability index Id3")), 68.70, 0.01);
    assert!(out["lab"].get("id2").is_none());
    let two = ok(lab::slake_durability(&ex(
        "slake_durability",
        json!({"cycles": [{"cycle": 1.0, "m_after": 2740.0}, {"cycle": 2.0, "m_after": 2725.0}]}),
    )));
    assert_approx!(
        f(&two["lab"]["id2"]),
        (2725.0 - 2517.08) / 239.34 * 100.0,
        0.01
    );
    assert_eq!(val(&two, "Durability (Gamble)"), json!("Medium high"));
    assert!(err_of(lab::slake_durability(&ex(
        "slake_durability",
        json!({"m_drum": null})
    )))
    .contains("Drum mass is required"));
}

// --------------------------------------------------------------------------- the preview endpoint's calculation

#[test]
fn preview_calculation_of_the_ucs_example() {
    // test_worksheet_preview_endpoint: the calculation behind it.
    let out = ok(lab::ucs(&ex("ucs", json!({}))));
    assert_approx!(f(&out["lab"]["qu"]), 106.3, 0.1);
    assert_eq!(
        err_of(lab::ucs(&data(json!({"height": 10})))),
        "Diameter is required"
    );
}
