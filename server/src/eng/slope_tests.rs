//! Port of the slope part of `backend/tests/test_eng_wall_slope.py`. Expected values come from
//! published examples (ACADS benchmark 1(a); Taylor's stability number; Das) or by hand.

use super::*;
use serde_json::json;

fn data(v: Value) -> Data {
    match v {
        Value::Object(m) => m,
        _ => Data::new(),
    }
}

fn with(base: &Data, extra: Value) -> Data {
    let mut out = base.clone();
    if let Value::Object(m) = extra {
        for (k, v) in m {
            out.insert(k, v);
        }
    }
    out
}

fn fs_of(r: &Value) -> f64 {
    r["checks"][0]["value"].as_f64().unwrap_or(f64::NAN)
}

fn approx(got: f64, want: f64) -> bool {
    (got - want).abs() <= (1e-6 * want.abs()).max(1e-12)
}

fn acads_1a() -> Data {
    data(json!({"mode": "circular", "geometry": "points",
                "surface": [{"x": 20, "y": 25}, {"x": 30, "y": 25}, {"x": 50, "y": 35}, {"x": 70, "y": 35}],
                "layers": [{"gamma": 20, "c": 3, "phi": 19.6}], "depth_limit": 10}))
}

#[test]
fn infinite_slope_hand_calcs() {
    // Das: seepage with the water table at the surface (m = 1):
    // FS = c'/(gsat z cos^2 b tan b) + g' tan phi' / (gsat tan b)
    let (b, z, gs, c, phi) = (20f64.to_radians(), 5.0, 20.0, 10.0, 25f64.to_radians());
    let expected =
        c / (gs * z * b.cos().powi(2) * b.tan()) + (gs - 9.81) * phi.tan() / (gs * b.tan());
    let r = analyse(&data(
        json!({"mode": "infinite", "beta": 20, "z": 5, "m": 1, "gamma": 18,
                                  "gamma_sat": 20, "c": 10, "phi": 25}),
    ))
    .unwrap();
    assert!((fs_of(&r) - expected).abs() <= 0.001);
    assert!((expected - 0.964).abs() <= 0.001);
    let dry = infinite_slope(0.0, 35.0, 18.0, 20.0, 30.0, 4.0, 0.0, 0.0);
    assert!(approx(
        dry.fs,
        35f64.to_radians().tan() / 30f64.to_radians().tan()
    ));
    let eq = infinite_slope(0.0, 35.0, 18.0, 20.0, 30.0, 4.0, 0.0, 0.1);
    let b30 = 30f64.to_radians();
    assert!(approx(
        eq.fs,
        (b30.cos() - 0.1 * b30.sin()) * 35f64.to_radians().tan() / (b30.sin() + 0.1 * b30.cos())
    ));
    assert_eq!(r["status"], "fail");
    assert!(r["classification"]
        .as_str()
        .unwrap()
        .contains("Failure expected"));
}

#[test]
fn acads_benchmark_1a_bishop() {
    // Giam & Donald (1989) ACADS problem 1(a): referee FS = 1.00 (Bishop programs report 0.98-1.00).
    let t0 = Instant::now();
    let r = analyse(&acads_1a()).unwrap();
    assert!(t0.elapsed().as_secs_f64() < 2.0);
    let fs_b = fs_of(&r);
    let fs_o = r["tables"][0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[0] == 1)
        .and_then(|row| row[5].as_f64())
        .unwrap();
    assert!((fs_b - 1.00).abs() <= 0.03);
    assert!(fs_o < fs_b);
    assert_eq!(r["tables"][2]["rows"].as_array().map(Vec::len), Some(40));
    assert!(serde_json::to_string(&r).is_ok());
}

#[test]
fn simple_geometry_matches_points_geometry() {
    let simple = analyse(&data(json!({"mode": "circular", "H": 10, "beta": 0.5f64.atan().to_degrees(),
                                       "layers": [{"gamma": 20, "c": 3, "phi": 19.6}], "depth_limit": 10})))
    .unwrap();
    let points = analyse(&acads_1a()).unwrap();
    assert!((fs_of(&simple) - fs_of(&points)).abs() <= 0.01);
}

#[test]
fn taylor_undrained_toe_circle() {
    // Taylor (1937) stability number for phi = 0 and beta = 60 deg: m = c / (F gamma H) = 0.191.
    let r = analyse(&data(json!({"mode": "circular", "H": 10, "beta": 60,
                                  "layers": [{"gamma": 20, "c": 40, "phi": 0}]})))
    .unwrap();
    let want = 40.0 / (0.191 * 20.0 * 10.0);
    assert!((fs_of(&r) - want).abs() <= 0.02 * want);
}

#[test]
fn cohesionless_slope_tends_to_infinite_slope() {
    let r = analyse(&data(json!({"mode": "circular", "H": 10, "beta": 30,
                                  "layers": [{"gamma": 20, "c": 0, "phi": 35}]})))
    .unwrap();
    let inf = 35f64.to_radians().tan() / 30f64.to_radians().tan();
    let fs = fs_of(&r);
    assert!(inf <= fs && fs <= inf * 1.06);
}

#[test]
fn water_surcharge_and_seismic_lower_the_fs() {
    let base = data(
        json!({"mode": "circular", "H": 10, "beta": 35, "bench_w": 3,
                           "layers": [{"bottom": 5, "gamma": 18, "c": 10, "phi": 25}, {"gamma": 19, "c": 20, "phi": 28}]}),
    );
    let dry = fs_of(&analyse(&base).unwrap());
    let wet = fs_of(
        &analyse(&with(
            &base,
            json!({"water": "phreatic", "phreatic": [{"x": 0, "y": 0}, {"x": 30, "y": 6}, {"x": 60, "y": 7}]}),
        ))
        .unwrap(),
    );
    let ru = fs_of(&analyse(&with(&base, json!({"water": "ru", "ru": 0.3}))).unwrap());
    let loaded = fs_of(&analyse(&with(&base, json!({"q": 30}))).unwrap());
    let t0 = Instant::now();
    let quake = analyse(&with(
        &base,
        json!({"kh": 0.15, "q": 30, "water": "ru", "ru": 0.2}),
    ))
    .unwrap();
    assert!(t0.elapsed().as_secs_f64() < 2.0);
    assert!(wet < dry && ru < dry && loaded < dry && fs_of(&quake) < loaded);
    assert_eq!(quake["checks"][0]["required"], "≥ 1.1");
}

#[test]
fn classification_bands() {
    assert!(classify(1.6, false).starts_with("Stable"));
    assert!(classify(1.3, false).starts_with("Marginal"));
    assert!(classify(1.1, false).starts_with("Unsafe"));
    assert!(classify(0.9, false).starts_with("Failure"));
    assert!(classify(1.12, true).starts_with("Stable"));
}

#[test]
fn slope_input_errors() {
    let e = |v: Value| analyse(&data(v)).unwrap_err().0;
    assert_eq!(
        e(json!({"mode": "circular", "H": 10, "beta": 30, "layers": []})),
        "Add at least one soil layer"
    );
    assert_eq!(
        e(json!({"mode": "circular", "H": 10, "beta": 30,
                 "layers": [{"bottom": 2, "gamma": 18, "c": 5, "phi": 30}, {"bottom": 4, "gamma": 18, "c": 5, "phi": 30}]})),
        "Soil layers: list them from the top down with decreasing bottom elevations"
    );
    assert!(analyse(&with(
        &acads_1a(),
        json!({"surface": [{"x": 0, "y": 10}, {"x": 10, "y": 0}, {"x": 20, "y": 0}]})
    ))
    .is_err());
    assert_eq!(
        e(
            json!({"mode": "circular", "H": 10, "beta": 30, "layers": [{"gamma": 18, "c": 0, "phi": 0}]})
        ),
        "Each soil layer needs c' or φ'"
    );
    assert_eq!(
        e(json!({"mode": "circular", "H": 10, "beta": 30})),
        "Add at least one soil layer"
    );
    assert_eq!(
        e(json!({"mode": "x"})),
        "Choose the infinite slope or the circular slip method"
    );
}

#[test]
fn slices_follow_n_slices() {
    let r = analyse(&with(&acads_1a(), json!({"n_slices": 30}))).unwrap();
    assert_eq!(r["tables"][2]["rows"].as_array().map(Vec::len), Some(30));
}

#[test]
fn text_points_are_read() {
    let r = analyse(&with(
        &acads_1a(),
        json!({"surface": "20 25; 30 25\n50,35; 70 35"}),
    ))
    .unwrap();
    assert_eq!(fs_of(&r), fs_of(&analyse(&acads_1a()).unwrap()));
}
