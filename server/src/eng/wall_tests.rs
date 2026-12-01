//! Port of the retaining wall part of `backend/tests/test_eng_wall_slope.py`.
//!
//! Das, Principles of Foundation Engineering, cantilever retaining wall example (7th ed.
//! Example 8.1): H' = 7.158 m, Ka = 0.350, Pa = 161.4 kN/m, sum V = 470.45 kN/m, MR = 1128.98,
//! MO = 379.25 kN.m/m, FS overturning 2.98, FS sliding 2.73 (with Pp = 215 kN/m), e = 0.406 m,
//! q_toe = 189.2 kPa, q_heel = 45.99 kPa, qu = 574.07 kPa, FS bearing 3.03.

use super::*;
use serde_json::json;

pub(crate) fn das_wall() -> Data {
    match json!({"H": 6.7, "toe": 0.7, "heel": 2.6, "t_top": 0.5, "t_bot": 0.7, "D_base": 0.7, "gamma_c": 23.58,
                 "gamma": 18, "phi": 30, "c": 0, "beta": 10, "found_phi": 20, "found_c": 40, "found_gamma": 19,
                 "D_front": 1.5, "passive": "yes"})
    {
        Value::Object(m) => m,
        _ => Data::new(),
    }
}

pub(crate) fn with(base: &Data, extra: Value) -> Data {
    let mut out = base.clone();
    if let Value::Object(m) = extra {
        for (k, v) in m {
            out.insert(k, v);
        }
    }
    out
}

fn v(result: &Value, label: &str) -> f64 {
    result["values"]
        .as_array()
        .and_then(|vs| vs.iter().find(|x| x["label"] == label))
        .and_then(|x| x["value"].as_f64())
        .unwrap_or(f64::NAN)
}

fn check<'a>(result: &'a Value, name: &str, case: &str) -> &'a Value {
    result["checks"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["check"] == name && c["case"] == case))
        .unwrap_or(&Value::Null)
}

fn cv(result: &Value, name: &str, case: &str) -> f64 {
    check(result, name, case)["value"]
        .as_f64()
        .unwrap_or(f64::NAN)
}

fn approx_abs(got: f64, want: f64, abs: f64) -> bool {
    (got - want).abs() <= abs
}

fn approx_rel(got: f64, want: f64, rel: f64) -> bool {
    (got - want).abs() <= rel * want.abs()
}

/// `pytest.approx(want)` with its default tolerance.
fn approx(got: f64, want: f64) -> bool {
    (got - want).abs() <= (1e-6 * want.abs()).max(1e-12)
}

fn notes_contain(result: &Value, part: &str) -> bool {
    result["notes"]
        .as_array()
        .is_some_and(|n| n.iter().any(|x| x.as_str().unwrap_or("").contains(part)))
}

#[test]
fn das_cantilever_wall_example() {
    let r = analyse(&das_wall()).unwrap();
    assert!(serde_json::to_string(&r).is_ok());
    assert!(approx_abs(
        v(&r, "Height of the pressure plane"),
        7.158,
        0.002
    ));
    assert!(approx_abs(v(&r, "Ka (c' = 0)"), 0.350, 0.001));
    assert!(approx_rel(v(&r, "Active thrust Pa"), 161.4, 0.005));
    assert!(approx_rel(v(&r, "ΣV"), 470.45, 0.003));
    assert!(approx_rel(v(&r, "ΣM resisting"), 1128.98, 0.003));
    assert!(approx_rel(v(&r, "ΣM overturning"), 379.25, 0.003));
    assert!(approx_abs(cv(&r, "Overturning FS", "Static"), 2.98, 0.01));
    assert!(approx_abs(cv(&r, "Sliding FS", "Static"), 2.73, 0.01));
    assert!(approx_rel(v(&r, "Passive resistance Pp"), 215.0, 0.003));
    assert!(approx_abs(v(&r, "Eccentricity e"), 0.406, 0.002));
    assert!(approx_abs(v(&r, "q_max (toe)"), 189.2, 0.5));
    assert!(approx_abs(v(&r, "q_min (heel)"), 45.99, 0.5));
    // Das takes Fcd = 1 + 0.4 D/B'; Hansen's Fcd for phi > 0 is used here, about 0.6 % lower qu.
    assert!(approx_rel(
        v(&r, "Ultimate bearing capacity qu"),
        574.07,
        0.01
    ));
    assert!(approx_abs(
        cv(&r, "Bearing FS = qu / q_max", "Static"),
        3.03,
        0.03
    ));
    assert_eq!(r["status"], "pass");
    assert!(r["checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["ok"] == true));
    assert!(notes_contain(&r, "Preliminary"));
    assert!(!r["standards"].as_array().unwrap().is_empty());
    assert!(!r["section"]["polygons"].as_array().unwrap().is_empty());
    assert!(!r["charts"][0]["series"].as_array().unwrap().is_empty());
    assert!(r["summary"]
        .as_str()
        .unwrap()
        .starts_with("FS overturning = 2.98"));
}

#[test]
fn without_passive_sliding_drops_to_das_value() {
    // Das: "if Pp is ignored, FS(sliding) = 1.37"
    let r = analyse(&with(&das_wall(), json!({"passive": "no"}))).unwrap();
    assert!(approx_abs(cv(&r, "Sliding FS", "Static"), 1.37, 0.01));
    assert_eq!(check(&r, "Sliding FS", "Static")["ok"], false);
    assert_eq!(r["status"], "fail");
}

#[test]
fn earth_pressure_coefficients() {
    assert!(approx(rankine_ka(30.0, 0.0).unwrap(), 1.0 / 3.0));
    assert!(approx(rankine_kp(30.0), 3.0));
    let rk = rankine_ka(30.0, 10.0).unwrap();
    assert!((coulomb_ka(30.0, 10.0, 0.0, 10.0).unwrap() - rk).abs() <= 1e-9 * rk);
    assert!(approx_abs(
        coulomb_ka(32.0, 32.0 * 2.0 / 3.0, 15.0, 0.0).unwrap(),
        0.4023,
        0.0002
    ));
    assert!(approx(
        mazindrani_ka(30.0, 10.0, 0.0, 50.0).unwrap() * 10f64.to_radians().cos(),
        rk
    ));
    let want = 1.0 / 3.0 - 2.0 * 10.0 * (1.0f64 / 3.0).sqrt() / 50.0;
    assert!(approx_rel(
        mazindrani_ka(30.0, 0.0, 10.0, 50.0).unwrap(),
        want,
        1e-6
    ));
    assert!(approx(
        mononobe_okabe_kae(34.0, 17.0, 5.0, 5.0, 0.0, 0.0).unwrap(),
        coulomb_ka(34.0, 17.0, 5.0, 5.0).unwrap()
    ));
}

/// Largest thrust over plane failure wedges behind a back face inclined theta (soil on the face).
#[allow(clippy::too_many_arguments)]
fn trial_wedge(phi: f64, delta: f64, theta: f64, alpha: f64, kh: f64, kv: f64) -> f64 {
    let (hh, gamma) = (1.0, 1.0);
    let (ph, dl, th, al) = (
        phi.to_radians(),
        delta.to_radians(),
        theta.to_radians(),
        alpha.to_radians(),
    );
    let mut best = 0.0f64;
    for k in 1..4000 {
        let rho = (k as f64 * 90.0 / 4000.0).to_radians();
        let (bx, by) = (-hh * th.tan(), hh);
        let den = rho.sin() - rho.cos() * al.tan();
        if den <= 1e-9 {
            continue;
        }
        let s = (hh - bx * al.tan()) / den;
        let (cx, cy) = (s * rho.cos(), s * rho.sin());
        let area = 0.5 * (bx * cy - cx * by).abs();
        let w = gamma * area;
        let (a11, a12, b1) = ((th + dl).cos(), -(rho - ph).sin(), kh * w);
        let (a21, a22, b2) = ((th + dl).sin(), (rho - ph).cos(), (1.0 - kv) * w);
        let det = a11 * a22 - a12 * a21;
        let p = (b1 * a22 - a12 * b2) / det;
        best = best.max(p);
    }
    2.0 * best / (gamma * hh * hh)
}

#[test]
fn coulomb_and_mononobe_okabe_match_trial_wedge() {
    for (phi, delta, theta, alpha, kh, kv) in [
        (30.0, 20.0, 0.0, 0.0, 0.0, 0.0),
        (32.0, 21.33, 15.0, 0.0, 0.0, 0.0),
        (30.0, 15.0, 10.0, 10.0, 0.0, 0.0),
        (35.0, 17.5, 0.0, 5.0, 0.2, 0.0),
        (34.0, 22.0, 8.0, 0.0, 0.15, 0.05),
    ] {
        let k = mononobe_okabe_kae(phi, delta, theta, alpha, kh, kv).unwrap() * (1.0 - kv);
        let want = trial_wedge(phi, delta, theta, alpha, kh, kv);
        assert!(approx_rel(k, want, 2e-3), "{phi} {delta} {theta} {alpha}");
    }
}

#[test]
fn wall_cohesion_tension_zone_and_water() {
    let base = with(&das_wall(), json!({"beta": 0}));
    let dry = analyse(&base).unwrap();
    let coh = analyse(&with(&base, json!({"c": 10}))).unwrap();
    assert!(approx_abs(
        v(&coh, "Depth of the tension zone"),
        2.0 * 10.0 / (18.0 * (1.0f64 / 3.0).sqrt()),
        0.03
    ));
    assert!(v(&coh, "Active thrust Pa") < v(&dry, "Active thrust Pa"));
    let wet = analyse(&with(&base, json!({"gw": 2.0}))).unwrap();
    assert!(cv(&wet, "Overturning FS", "Static") < cv(&dry, "Overturning FS", "Static"));
    assert!(notes_contain(&wet, "Groundwater behind the wall"));
    let sur = analyse(&with(&base, json!({"q": 20}))).unwrap();
    assert!(approx_rel(
        v(&sur, "Active thrust Pa") - v(&dry, "Active thrust Pa"),
        20.0 / 3.0 * 6.7,
        0.01
    ));
}

#[test]
fn wall_seismic_and_coulomb_and_errors() {
    let r = analyse(&with(&das_wall(), json!({"kh": 0.15}))).unwrap();
    assert!(cv(&r, "Overturning FS", "Seismic") < cv(&r, "Overturning FS", "Static"));
    assert!(v(&r, "K_AE (Mononobe–Okabe)") > v(&r, "Ka (c' = 0)"));
    assert!(r["summary"]
        .as_str()
        .unwrap()
        .contains("FS overturning, seismic"));
    let g = analyse(&with(
        &das_wall(),
        json!({"method": "coulomb", "wall_type": "gravity", "heel": 0.0, "t_top": 0.6, "t_bot": 2.4,
               "back_batter": 0.8, "toe": 0.6, "beta": 0}),
    ))
    .unwrap();
    assert!(approx_abs(
        v(&g, "Plane inclination from vertical θ"),
        0.8f64.atan2(6.7).to_degrees(),
        0.01
    ));
    assert!(serde_json::to_string(&g).is_ok());
    assert!(analyse(&with(&das_wall(), json!({"beta": 30}))).is_err());
    assert!(analyse(&with(&das_wall(), json!({"kh": 0.5}))).is_err());
    assert!(analyse(&with(&das_wall(), json!({"t_bot": 0.3}))).is_err());
    let tiny = analyse(&with(
        &das_wall(),
        json!({"heel": 0.0, "toe": 0.0, "passive": "no"}),
    ))
    .unwrap();
    assert_eq!(tiny["status"], "fail");
    assert!(notes_contain(&tiny, "overturns"));
    assert!(serde_json::to_string(&tiny).is_ok());
}

#[test]
fn input_messages() {
    let e = |extra: Value| analyse(&with(&das_wall(), extra)).unwrap_err().0;
    assert_eq!(e(json!({"H": "x"})), "Wall height H must be a number");
    assert_eq!(e(json!({"H": ""})), "Wall height H is required");
    assert_eq!(e(json!({"H": 0.2})), "Wall height H must be at least 0.5");
    assert_eq!(
        e(json!({"gamma_sat": 9})),
        "Backfill saturated unit weight γsat must be at least 9.91"
    );
    assert_eq!(e(json!({"method": "x"})), "Choose Rankine or Coulomb");
    assert_eq!(
        e(json!({"delta": 31})),
        "Wall friction δ must be at most 30"
    );
}
