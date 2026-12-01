//! Laboratory worksheets 05.19–05.23: the calculation tests of `backend/tests/test_lab_ext.py`
//! (chemistry, permeability, point load, relative density, dispersivity, pile notes).

mod lab_common;

use lab_common::{data, ex, f, lab_results, val};
use serde_json::{json, Value};
use soilboring_server::calc::{lab, lab_ext as c};

fn ok(result: Result<Value, soilboring_server::calcbase::CalcError>) -> Value {
    result.unwrap_or_else(|e| panic!("calculation failed: {}", e.0))
}

// --------------------------------------------------------------------------- 05.19 chemistry

#[test]
fn chemistry_example_by_hand() {
    let out = ok(c::chemistry(&ex("chemistry", json!({}))));
    let l = &out["lab"];
    // SO4 = 0.0365 g BaSO4 × 96.06/233.39 / 10 g × 100 = 0.1502 %  -> S1 (0.10 ≤ SO4 < 0.20)
    assert_approx!(f(&l["so4_soil"]), 0.150, 0.001);
    // Cl = (2.85 − 0.15) mL × 0.0141 N × 35 450 / 50 mL = 26.99 mg/L
    assert_approx!(f(&l["cl_water"]), 26.99, 0.05); // stored to 0.1 mg/L
                                                    // water 420 mg/L -> S1 as well; S1: w/cm 0.50, f'c 28 MPa (ACI 318-19 Table 19.3.2.1)
    assert_eq!(l["exposure"], json!("S1"));
    assert_eq!(val(&out, "Maximum w/cm (governing)"), json!(0.5));
    assert_eq!(val(&out, "Minimum f'c (governing)"), json!(28.0));
    // LOI: (45.00 − 43.60) / (45.00 − 20.00) = 5.6 %
    assert_approx!(f(&l["organic"]), 5.6);
    // Resistivity 1800 Ω·cm < 2000: aggressive to steel; pH 6.6, Cl 180 ppm, SO4 1502 ppm are not.
    assert_eq!(l["steel"], json!("aggressive"));
    assert_eq!(val(&out, "Corrosion criteria met"), json!("1 / 4"));
    assert_eq!(f(&l["ph_soil"]), 6.6);
    assert_eq!(f(&l["resistivity"]), 1800.0);
}

#[test]
fn sulfate_classes_soil() {
    for (pct, cls) in [
        (0.0, "S0"),
        (0.099, "S0"),
        (0.10, "S1"),
        (0.199, "S1"),
        (0.20, "S2"),
        (2.0, "S2"),
        (2.01, "S3"),
    ] {
        assert_eq!(c::sulfate_class_soil(pct), cls, "{pct}");
    }
}

#[test]
fn sulfate_classes_water() {
    for (ppm, cls) in [
        (149.0, "S0"),
        (150.0, "S1"),
        (1499.0, "S1"),
        (1500.0, "S2"),
        (10000.0, "S2"),
        (10001.0, "S3"),
    ] {
        assert_eq!(c::sulfate_class_water(ppm), cls, "{ppm}");
    }
}

#[test]
fn chemistry_worst_value_seawater_and_chloride() {
    let out = ok(c::chemistry(&data(json!({
        "soil": [{"so4_pct": 0.05, "ph": 7.2}, {"so4_pct": 2.5, "ph": 5.0}], "water": [{"cl": 600, "so4": 100}]}))));
    assert_eq!(out["lab"]["exposure"], json!("S3")); // 2.5 % governs over 0.05 %
    assert_eq!(
        val(&out, "Chloride exposure class (reinforced concrete)"),
        json!("C2")
    ); // 600 > 500 ppm
       // S3 w/cm 0.45 and C2 w/cm 0.40 -> 0.40; f'c max(31, 35) = 35 MPa
    assert_eq!(val(&out, "Maximum w/cm (governing)"), json!(0.4));
    assert_eq!(val(&out, "Minimum f'c (governing)"), json!(35.0));
    // pH 5.0 < 5.5, Cl 600 > 500, SO4 25 000 ppm > 2000: three of three measured indicators
    assert_eq!(out["lab"]["steel"], json!("aggressive"));
    assert_eq!(val(&out, "Corrosion criteria met"), json!("3 / 3"));
    let sea = ok(c::chemistry(&data(
        json!({"water": [{"so4": 50, "ph": 7.8}], "seawater": true}),
    )));
    assert_eq!(sea["lab"]["exposure"], json!("S1"));
    assert_eq!(
        val(&sea, "Chloride exposure class (reinforced concrete)"),
        json!("C2")
    );
    let clean = ok(c::chemistry(&data(json!({
        "soil": [{"ph": 7, "so4_pct": 0.02, "cl": 50, "resistivity": 5000}]}))));
    assert_eq!(clean["lab"]["exposure"], json!("S0"));
    assert_eq!(clean["lab"]["steel"], json!("not_aggressive"));
    assert_eq!(val(&clean, "Maximum w/cm (governing)"), json!("No limit"));
}

#[test]
fn chemistry_input_checks() {
    assert!(c::chemistry(&data(json!({}))).is_err());
    assert!(c::chemistry(&data(json!({"soil": [{"ph": 15}]}))).is_err());
    assert!(c::chemistry(&data(json!({"soil": [{"baso4": 0.1}]}))).is_err()); // no aliquot mass
                                                                              // ash heavier than the dry soil
    assert!(c::chemistry(&data(
        json!({"loi": [{"m_dish": 20, "m_dry": 30, "m_ash": 31}]})
    ))
    .is_err());
}

// --------------------------------------------------------------------------- 05.20 permeability

#[test]
fn constant_head_by_hand() {
    let out = ok(c::permeability_lab(&data(
        json!({"method": "constant", "diameter": 10, "length": 15,
        "constant_trials": [{"head": 60, "volume": 250, "time": 120, "temp": 25}]}),
    )));
    // A = π·10²/4 = 78.540 cm²; kT = 250·15 / (78.540·60·120) = 6.6314e-3 cm/s
    // η25/η20 = 0.00895/0.01009 = 0.88702 -> k20 = 5.882e-3 cm/s
    let k = f(&out["lab"]["k"]);
    assert!((k - 5.882e-3).abs() <= 1e-3 * 5.882e-3, "{k}");
    assert_eq!(val(&out, "Degree of permeability"), json!("Medium")); // 1e-3 < k ≤ 1e-1 (Terzaghi & Peck)
}

#[test]
fn falling_head_by_hand() {
    let trial = json!({"h1": 100, "h2": 80, "time": 600, "temp": 20});
    let out = ok(c::permeability_lab(&data(
        json!({"method": "falling", "diameter": 10, "length": 12,
        "standpipe": 1.0, "falling_trials": [trial.clone(), trial.clone(), trial]}),
    )));
    // a/A = (1/10)² = 0.01; k = 0.01·12/600 · ln(100/80) = 2e-4 · 0.22314 = 4.463e-5 cm/s
    let k = f(&out["lab"]["k"]);
    assert!((k - 4.463e-5).abs() <= 1e-3 * 4.463e-5, "{k}");
    assert_eq!(val(&out, "Degree of permeability"), json!("Low"));
    assert_eq!(c::permeability_class(5e-8), "Practically impermeable");
}

#[test]
fn permeability_example_and_checks() {
    let out = ok(c::permeability_lab(&ex("permeability_lab", json!({}))));
    let k = f(&out["lab"]["k"]);
    assert!((k - 5.824e-3).abs() <= 2e-3 * 5.824e-3, "{k}"); // mean of 5.882, 5.765 and 5.824 e-3
    assert_approx!(f(&out["lab"]["e"]), 0.656, 0.001); // ρd = 1885/1178.1 = 1.600; e = 2.65/1.600 − 1
    assert!(c::permeability_lab(&data(
        json!({"method": "falling", "diameter": 10, "length": 12,
        "standpipe": 1, "falling_trials": [{"h1": 50, "h2": 80, "time": 60}]})
    ))
    .is_err());
    assert!(c::permeability_lab(&data(
        json!({"method": "constant", "diameter": 10, "length": 12,
        "constant_trials": [{"head": 10, "volume": 5, "time": 6, "temp": 50}]})
    ))
    .is_err());
}

// --------------------------------------------------------------------------- 05.21 point load

#[test]
fn point_load_by_hand() {
    let out = ok(c::point_load(&data(
        json!({"specimens": [{"type": "diametral", "d": 50, "load": 5}]}),
    )));
    // Is = 5000 N / 50² mm² = 2.0 MPa; F = (50/50)^0.45 = 1; UCS = 22 × 2.0 = 44 MPa
    assert_eq!(f(&out["lab"]["is50"]), 2.0);
    assert_eq!(f(&out["lab"]["ucs"]), 44.0);
    assert_eq!(val(&out, "Strength (ISRM 1985)"), json!("High")); // 1–3 MPa
    assert_eq!(
        val(&out, "Rock strength grade (ISRM 1981)"),
        json!("R3 – Medium strong")
    ); // 25–50 MPa
    let axial = ok(c::point_load(&data(json!({"k_factor": 24,
        "specimens": [{"type": "axial", "d": 40, "w": 50, "load": 6}]}))));
    // De² = 4·50·40/π = 2546.5 mm²; Is = 6000/2546.5 = 2.3562; De = 50.463; F = 1.00415; Is(50) = 2.366
    assert_approx!(f(&axial["lab"]["is50"]), 2.37, 0.005);
    assert_approx!(f(&axial["lab"]["ucs"]), 24.0 * 2.366, 0.1);
}

#[test]
fn point_load_mean_drops_extremes() {
    let ten: Vec<f64> = (1..=10).map(f64::from).collect();
    assert_eq!(c::trimmed_mean(&ten), Ok((5.5, 4))); // 3..8
    assert_eq!(
        c::trimmed_mean(&[1.0, 2.0, 3.0, 4.0, 5.0, 100.0]),
        Ok((3.5, 2))
    ); // without 1 and 100
    assert_eq!(c::trimmed_mean(&[1.0, 2.0, 6.0]), Ok((3.0, 0)));
    let out = ok(c::point_load(&data(
        json!({"specimens": [{"d": 50, "load": 5},
        {"d": 50, "load": 50, "valid": "invalid"}]}),
    )));
    assert_eq!(out["lab"]["n"], json!(1)); // the invalid test is left out
    assert_eq!(f(&out["lab"]["is50"]), 2.0);
    assert!(c::point_load(&data(
        json!({"specimens": [{"type": "axial", "d": 40, "load": 6}]})
    ))
    .is_err()); // no width
    assert!(c::point_load(&data(
        json!({"specimens": [{"d": 50, "load": 5, "valid": "invalid"}]})
    ))
    .is_err());
}

// --------------------------------------------------------------------------- 05.22 relative density

#[test]
fn relative_density_by_hand() {
    let out = ok(c::relative_density(&data(
        json!({"rho_min_manual": 1.40, "rho_max_manual": 1.75,
        "gs": 2.65, "field": [{"rho_d": 1.60}]}),
    )));
    // Dr = 1.75 (1.60 − 1.40) / (1.60 (1.75 − 1.40)) = 0.35 / 0.56 = 62.5 %
    assert_eq!(f(&out["lab"]["dr"]), 62.5);
    // emax = 2.65/1.40 − 1 = 0.893; emin = 2.65/1.75 − 1 = 0.514
    assert_approx!(f(&out["lab"]["e_max"]), 0.893, 0.001);
    assert_approx!(f(&out["lab"]["e_min"]), 0.514, 0.001);
    assert_eq!(val(&out, "Density"), json!("Medium dense"));
    assert_approx!(
        f(&val(&out, "Friction angle φ' estimate (Meyerhof 1956)")),
        37.4,
        0.05
    ); // 28 + 0.15 × 62.5
    let by_gamma = ok(c::relative_density(&data(
        json!({"rho_min_manual": 1.40, "rho_max_manual": 1.75,
        "field": [{"gamma_d": 1.60 * 9.81}]}),
    )));
    assert_eq!(f(&by_gamma["lab"]["dr"]), 62.5);
}

#[test]
fn relative_density_example_trials() {
    let out = ok(c::relative_density(&ex("relative_density", json!({}))));
    // ρmin = (8462 − 4500)/2830 = 1.400; ρmax = (9450 − 4500)/(2830 − 182.4·0.2) = 1.772
    assert_approx!(f(&out["lab"]["rho_min"]), 1.400, 0.0005);
    assert_approx!(f(&out["lab"]["rho_max"]), 1.772, 0.0005);
    assert_approx!(f(&out["lab"]["dr"]), 59.5, 0.1);
    assert!(
        c::relative_density(&data(json!({"rho_min_manual": 1.7, "rho_max_manual": 1.5}))).is_err()
    );
    // Below zero: shown in the summary, not stored in the results.
    let mut loose = ok(c::relative_density(&data(
        json!({"rho_min_manual": 1.4, "rho_max_manual": 1.75,
        "field": [{"rho_d": 1.35}]}),
    )));
    let spec = lab_results()["relative_density"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    lab::bound_lab(&mut loose, &spec);
    assert!(loose["summary"]
        .as_str()
        .unwrap_or("")
        .starts_with("Dr = -18.5"));
    assert!(loose["lab"].get("dr").is_none());
}

// --------------------------------------------------------------------------- 05.23 dispersivity

#[test]
fn dispersivity_governing_indicator() {
    let out = ok(c::dispersivity(&ex("dispersivity", json!({}))));
    // crumb 2 -> intermediate; ND3 -> intermediate; 9/36 = 25 % dispersion -> non-dispersive
    assert_eq!(
        out["lab"],
        json!({"crumb_grade": 2, "pinhole_class": "ND3", "dispersion_pct": 25.0, "verdict": "intermediate"})
    );
    let worst = ok(c::dispersivity(&data(
        json!({"crumbs": [{"g_2min": 1, "g_1h": 1, "g_6h": 1}],
        "pinhole_class": "D1"}),
    )));
    assert_eq!(worst["lab"]["verdict"], json!("dispersive"));
    let dht = ok(c::dispersivity(&data(
        json!({"finer_without": 20, "finer_with": 30}),
    ))); // 66.7 % > 50 %
    assert_eq!(dht["lab"]["verdict"], json!("dispersive"));
    assert_eq!(c::dispersion_verdict(30.0), "intermediate");
    assert_eq!(c::dispersion_verdict(29.9), "non_dispersive");
    assert!(c::dispersivity(&data(json!({}))).is_err());
    assert!(c::dispersivity(&data(json!({"crumbs": [{"g_2min": 5}]}))).is_err());
}

// --------------------------------------------------------------------------- the analysis hook

#[test]
fn pile_notes_from_chemistry_tests() {
    // test_pile_analysis_gets_chemistry_notes: a chemistry test with SO4 0.5 % (class S2) and
    // resistivity 900 Ω·cm (aggressive to steel) gives both notes.
    let results = ok(c::chemistry(&data(
        json!({"soil": [{"so4_pct": 0.5, "resistivity": 900}]}),
    )))["lab"]
        .clone();
    assert_eq!(results["exposure"], json!("S2"));
    let tests = [
        json!({"test_type": "chemistry", "results": results}),
        json!({"test_type": "chemistry", "results": {"exposure": "S1"}}),
        json!({"test_type": "atterberg", "results": {"exposure": "S3", "steel": "aggressive"}}),
        json!({"test_type": "chemistry", "results": null}),
    ];
    let notes = c::pile_notes(&tests);
    assert_eq!(
        notes,
        vec![
            c::pile_sulfate_note("S2").expect("S2").to_string(),
            c::PILE_STEEL_NOTE.to_string()
        ]
    );
    assert!(
        c::pile_notes(&[json!({"test_type": "chemistry", "results": {"exposure": "S0"}})])
            .is_empty()
    );
    // The saved example record: class S1 and the summary starts with it.
    let example = ok(c::chemistry(&ex("chemistry", json!({}))));
    assert_eq!(example["lab"]["exposure"], json!("S1"));
    assert!(example["summary"]
        .as_str()
        .unwrap_or("")
        .starts_with("Class = S1"));
}
