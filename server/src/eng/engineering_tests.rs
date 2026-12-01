//! Port of `backend/tests/test_engineering.py`: the same inputs and expected values (hand
//! calculations written out with math, not taken from the module's own helpers).

use super::*;
use serde_json::json;

const PRELIM: &str = "Preliminary estimate";

fn approx(got: f64, want: f64, abs: f64) -> bool {
    (got - want).abs() <= abs
}

/// `pytest.approx(want)` with its default tolerance (rel 1e-6, abs 1e-12).
fn approx_default(got: f64, want: f64) -> bool {
    (got - want).abs() <= (1e-6 * want.abs()).max(1e-12)
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn has_prelim(res: &Value) -> bool {
    res["notes"]
        .as_array()
        .is_some_and(|n| n.iter().any(|x| x.as_str().unwrap_or("").contains(PRELIM)))
}

fn any_note(res: &Value, part: &str) -> bool {
    res["notes"]
        .as_array()
        .is_some_and(|n| n.iter().any(|x| x.as_str().unwrap_or("").contains(part)))
}

/// `json.dumps(result, allow_nan=False)`: every number is finite (non-finite ones would have
/// been turned into strings), so this only checks the value serialises.
fn json_ok(res: &Value) {
    assert!(serde_json::to_string(res).is_ok());
}

fn deg(x: f64) -> f64 {
    x.to_radians()
}

fn bearing(b: f64, l: Option<f64>, df: f64, c: f64, phi: f64, gamma: f64) -> BearingArgs {
    BearingArgs {
        b,
        l,
        df,
        c,
        phi_deg: phi,
        gamma,
        gw_depth: None,
        gamma_sat: None,
        fs: 3.0,
    }
}

// --------------------------------------------------------------------------- A) bearing capacity

#[test]
fn factors_phi_30() {
    let fa = bearing_capacity_factors(30.0).unwrap();
    assert!(approx(fa.nq, 18.40, 0.02));
    assert!(approx(fa.nc, 30.14, 0.02));
    assert!(approx(fa.ngamma, 22.40, 0.02));
}

#[test]
fn factors_phi_0() {
    let fa = bearing_capacity_factors(0.0).unwrap();
    assert_eq!(fa.to_value(), json!({"Nc": 5.14, "Nq": 1.0, "Ngamma": 0.0}));
}

#[test]
fn strip_undrained_surface() {
    let res = bearing_capacity_shallow(&bearing(1.5, None, 0.0, 50.0, 0.0, 18.0)).unwrap();
    assert!(approx(f(&res["qu"]), 257.0, 0.05));
    assert_eq!(f(&res["factors"]["Nc"]), 5.14);
    assert_eq!(f(&res["factors"]["Nq"]), 1.0);
    assert_eq!(f(&res["factors"]["Ngamma"]), 0.0);
    assert!(approx(f(&res["q_allow"]), 257.0 / 3.0, 0.05));
    assert_eq!(res["inputs"]["footing"], "strip");
    assert!(has_prelim(&res));
    json_ok(&res);
}

#[test]
fn square_footing_hand_calc() {
    let phi = deg(30.0);
    let nq = (std::f64::consts::PI * phi.tan()).exp() * deg(60.0).tan().powi(2);
    let nc = (nq - 1.0) / phi.tan();
    let ng = 2.0 * (nq + 1.0) * phi.tan();
    let (sc, sq, sg) = (1.0 + nq / nc, 1.0 + phi.tan(), 0.6);
    let k = 0.5;
    let dq = 1.0 + 2.0 * phi.tan() * (1.0 - phi.sin()).powi(2) * k;
    let dc = dq - (1.0 - dq) / (nc * phi.tan());
    let q = 18.0;
    let qu = 10.0 * nc * sc * dc + q * nq * sq * dq + 0.5 * 18.0 * 2.0 * ng * sg;
    let res = bearing_capacity_shallow(&bearing(2.0, Some(2.0), 1.0, 10.0, 30.0, 18.0)).unwrap();
    assert!(approx(f(&res["qu"]), qu, 0.1));
    assert!(approx_default(f(&res["q_overburden"]), 18.0));
    assert!(approx(f(&res["q_net_allow"]), (qu - q) / 3.0, 0.1));
    assert!(approx(f(&res["factors"]["depth"]["dq"]), dq, 0.001));
    assert_eq!(f(&res["factors"]["shape"]["sgamma"]), 0.6);
}

#[test]
fn deep_footing_uses_arctan() {
    let res = bearing_capacity_shallow(&bearing(1.0, None, 2.0, 0.0, 32.0, 18.0)).unwrap();
    assert!(approx(f(&res["factors"]["depth"]["k"]), 2f64.atan(), 0.001));
    assert!(any_note(&res, "arctan"));
}

#[test]
fn groundwater_reduces_capacity() {
    let common = BearingArgs {
        gamma_sat: Some(20.0),
        ..bearing(2.0, None, 1.0, 0.0, 32.0, 18.0)
    };
    let run = |gw: Option<f64>| {
        bearing_capacity_shallow(&BearingArgs {
            gw_depth: gw,
            ..common
        })
        .unwrap()
    };
    let deep = run(None);
    let surface = run(Some(0.0));
    let partial = run(Some(2.0));
    assert!(f(&surface["qu"]) < f(&partial["qu"]) && f(&partial["qu"]) < f(&deep["qu"]));
    assert!(approx(
        f(&surface["q_overburden"]),
        (20.0 - 9.81) * 1.0,
        0.05
    ));
    assert!(approx(f(&surface["gamma_eff"]), 10.19, 0.01));
    assert!(approx(
        f(&partial["gamma_eff"]),
        10.19 + 0.5 * (18.0 - 10.19),
        0.01
    ));
    let far = run(Some(3.0));
    assert_eq!(far["qu"], deep["qu"]);
}

#[test]
fn gamma_sat_default() {
    let res = bearing_capacity_shallow(&BearingArgs {
        gw_depth: Some(0.0),
        ..bearing(1.0, None, 1.0, 0.0, 30.0, 18.0)
    })
    .unwrap();
    assert_eq!(f(&res["inputs"]["gamma_sat"]), 19.0);
    assert!(approx(f(&res["q_overburden"]), 19.0 - 9.81, 0.05));
}

#[test]
fn bearing_invalid() {
    let base = bearing(1.0, None, 1.0, 0.0, 30.0, 18.0);
    let cases = [
        BearingArgs { b: -1.0, ..base },
        BearingArgs { b: 0.0, ..base },
        BearingArgs {
            b: 2.0,
            l: Some(1.0),
            ..base
        },
        BearingArgs { df: -0.5, ..base },
        BearingArgs { c: -5.0, ..base },
        BearingArgs {
            phi_deg: 55.0,
            ..base
        },
        BearingArgs {
            phi_deg: -1.0,
            ..base
        },
        BearingArgs { gamma: 0.0, ..base },
        BearingArgs { fs: 0.5, ..base },
        BearingArgs {
            gw_depth: Some(-1.0),
            ..base
        },
        BearingArgs {
            gamma_sat: Some(9.0),
            ..base
        },
        BearingArgs {
            phi_deg: 0.0,
            ..base
        },
        BearingArgs {
            b: f64::NAN,
            ..base
        },
    ];
    for case in cases {
        assert!(bearing_capacity_shallow(&case).is_err(), "{case:?}");
    }
    // B="1": a string is not a number (scalars arrive as f64 here; the JSON check is `_num`).
    assert_eq!(
        num_v("B", Some(&json!("1")), above(0.0)).unwrap_err().0,
        "B must be a number"
    );
    assert_eq!(
        bearing_capacity_shallow(&BearingArgs {
            b: f64::NAN,
            ..base
        })
        .unwrap_err()
        .0,
        "B must be a finite number"
    );
}

// --------------------------------------------------------------------------- B) Decourt

fn uniform(n: f64, deepest: i32) -> Value {
    Value::Array(
        (1..=deepest)
            .map(|d| json!({"depth": d as f64, "n": n}))
            .collect(),
    )
}

fn sand() -> Value {
    json!([{"top": 0, "base": 15, "uscs": "SP"}])
}

fn clay() -> Value {
    json!([{"top": 0, "base": 15, "uscs": "CH"}])
}

fn pile<'a>(d: f64, spt: &'a Value, layers: &'a Value) -> PileArgs<'a> {
    PileArgs {
        diameter: d,
        spt,
        layers,
        pile_type: "driven",
        fs_shaft: 2.5,
        fs_tip: 2.5,
    }
}

#[test]
fn decourt_uniform_sand_driven() {
    let (spt, lay) = (uniform(20.0, 12), sand());
    let res = pile_capacity_decourt(&pile(0.4, &spt, &lay), 10.0).unwrap();
    let ap = std::f64::consts::PI * 0.4f64.powi(2) / 4.0;
    let qp = 400.0 * 20.0;
    let qs = 10.0 * (20.0 / 3.0 + 1.0);
    let q_tip = qp * ap;
    let q_shaft = qs * std::f64::consts::PI * 0.4 * 10.0;
    assert_eq!(f(&res["tip"]["Np"]), 20.0);
    assert!(approx_default(f(&res["tip"]["qp"]), 8000.0));
    assert!(approx(f(&res["Qp"]), 1005.3, 0.05));
    assert!(approx(q_tip, 1005.3, 0.05));
    assert!(approx(f(&res["Qs"]), 963.4, 0.05));
    assert!(approx(q_shaft, 963.4, 0.05));
    assert!(approx(f(&res["Qult"]), q_tip + q_shaft, 0.1));
    assert!(approx(f(&res["Qallow"]), q_tip / 2.5 + q_shaft / 2.5, 0.1));
    assert_eq!(res["shaft"]["slices"].as_array().map(Vec::len), Some(10));
    assert!(res["method"].as_str().unwrap_or("").starts_with("Decourt"));
    assert!(has_prelim(&res));
    json_ok(&res);
}

#[test]
fn decourt_uniform_clay_uses_k120() {
    let (spt, lay) = (uniform(10.0, 12), clay());
    let res = pile_capacity_decourt(&pile(0.4, &spt, &lay), 10.0).unwrap();
    assert_eq!(f(&res["tip"]["K"]), 120.0);
    assert_eq!(res["tip"]["soil_class"], "clay");
    assert!(approx(
        f(&res["Qp"]),
        120.0 * 10.0 * std::f64::consts::PI * 0.4f64.powi(2) / 4.0,
        0.05
    ));
    assert!(approx(
        f(&res["Qs"]),
        10.0 * (10.0 / 3.0 + 1.0) * std::f64::consts::PI * 0.4 * 10.0,
        0.05
    ));
}

#[test]
fn decourt_bored_vs_driven_ratios() {
    let ml = json!([{"top": 0, "base": 15, "uscs": "ML"}]);
    let spt = uniform(15.0, 12);
    for (layers, a, b) in [(sand(), 0.50, 0.50), (clay(), 0.85, 0.80), (ml, 0.60, 0.65)] {
        let d = pile_capacity_decourt(&pile(0.6, &spt, &layers), 8.0).unwrap();
        let bo = pile_capacity_decourt(
            &PileArgs {
                pile_type: "bored",
                ..pile(0.6, &spt, &layers)
            },
            8.0,
        )
        .unwrap();
        assert!(approx(f(&bo["Qp"]) / f(&d["Qp"]), a, 0.001));
        assert!(approx(f(&bo["Qs"]) / f(&d["Qs"]), b, 0.001));
    }
}

#[test]
fn decourt_silt_k_values() {
    let spt = uniform(10.0, 12);
    let ml_l = json!([{"top": 0, "base": 15, "uscs": "ML"}]);
    let mh_l = json!([{"top": 0, "base": 15, "uscs": "MH"}]);
    let ml = pile_capacity_decourt(&pile(0.4, &spt, &ml_l), 6.0).unwrap();
    let mh = pile_capacity_decourt(&pile(0.4, &spt, &mh_l), 6.0).unwrap();
    assert!(f(&ml["tip"]["K"]) == 250.0 && ml["tip"]["soil_class"] == "sandy_silt");
    assert!(f(&mh["tip"]["K"]) == 200.0 && mh["tip"]["soil_class"] == "clayey_silt");
}

#[test]
fn decourt_layered_hand_calc() {
    let spt = Value::Array(
        (1..=12)
            .map(|d| json!({"depth": d as f64, "n": if d <= 5 { 10 } else { 8 }}))
            .collect(),
    );
    let layers = json!([{"top": 0, "base": 5, "uscs": "SM"}, {"top": 5, "base": 12, "uscs": "CL"}]);
    let p = std::f64::consts::PI * 0.5;
    let ap = std::f64::consts::PI * 0.25 / 4.0;
    let (q10, q8) = (10.0 * (10.0 / 3.0 + 1.0), 10.0 * (8.0 / 3.0 + 1.0));
    let driven = pile_capacity_decourt(&pile(0.5, &spt, &layers), 10.0).unwrap();
    assert!(approx(f(&driven["Qs"]), p * (6.0 * q10 + 4.0 * q8), 0.1));
    assert!(approx(f(&driven["Qp"]), 120.0 * 8.0 * ap, 0.05));
    let bored = pile_capacity_decourt(
        &PileArgs {
            pile_type: "bored",
            ..pile(0.5, &spt, &layers)
        },
        10.0,
    )
    .unwrap();
    assert!(approx(
        f(&bored["Qs"]),
        p * (5.0 * q10 * 0.5 + q10 * 0.8 + 4.0 * q8 * 0.8),
        0.1
    ));
    assert!(approx(f(&bored["Qp"]), 0.85 * 120.0 * 8.0 * ap, 0.05));
    let classes: Vec<&str> = driven["shaft"]["slices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["soil_class"].as_str().unwrap())
        .collect();
    let mut want = vec!["sand"; 5];
    want.extend(vec!["clay"; 5]);
    assert_eq!(classes, want);
}

#[test]
fn decourt_shaft_n_limits_and_tip_window() {
    let (spt, lay) = (uniform(1.0, 12), sand());
    let low = pile_capacity_decourt(&pile(0.4, &spt, &lay), 5.0).unwrap();
    assert!(approx(
        f(&low["Qs"]),
        10.0 * (3.0 / 3.0 + 1.0) * std::f64::consts::PI * 0.4 * 5.0,
        0.05
    ));
    assert_eq!(f(&low["tip"]["Np"]), 1.0);
    let spt = Value::Array(
        (1..=12)
            .map(|d| json!({"depth": d as f64, "n": d * 2}))
            .collect(),
    );
    let res = pile_capacity_decourt(&pile(1.0, &spt, &lay), 10.0).unwrap();
    assert!(approx_default(
        f(&res["tip"]["Np"]),
        (18.0 + 20.0 + 22.0) / 3.0
    ));
}

#[test]
fn decourt_nearest_spt_when_window_empty() {
    let mut rows: Vec<Value> = [1.5, 3.0, 4.5, 6.0, 7.5, 9.0]
        .iter()
        .map(|d| json!({"depth": d, "n": 12}))
        .collect();
    rows[5]["n"] = json!(30);
    let spt = Value::Array(rows);
    let lay = sand();
    let res = pile_capacity_decourt(&pile(0.3, &spt, &lay), 8.5).unwrap();
    assert_eq!(f(&res["tip"]["Np"]), 30.0);
    assert!(any_note(&res, "nearest SPT"));
}

#[test]
fn decourt_unknown_uscs_is_clay() {
    let spt = uniform(10.0, 12);
    let lay = json!([{"top": 0, "base": 15, "uscs": "XX"}]);
    let res = pile_capacity_decourt(&pile(0.4, &spt, &lay), 5.0).unwrap();
    assert_eq!(res["tip"]["soil_class"], "clay");
    assert!(any_note(&res, "not recognised"));
}

#[test]
fn decourt_soil_class_mapping() {
    assert_eq!(decourt_soil_class(Some("CL")), Some("clay"));
    assert_eq!(decourt_soil_class(Some("cl-ml")), Some("clay"));
    assert_eq!(decourt_soil_class(Some("PT")), Some("clay"));
    assert_eq!(decourt_soil_class(Some("ML")), Some("sandy_silt"));
    assert_eq!(decourt_soil_class(Some("MH")), Some("clayey_silt"));
    for s in [
        "SM", "SC", "SP", "SW", "GW", "GP", "GM", "GC", "SP-SM", "GW-GC",
    ] {
        assert_eq!(decourt_soil_class(Some(s)), Some("sand"), "{s}");
    }
    assert_eq!(decourt_soil_class(Some("??")), None);
}

#[test]
fn decourt_errors() {
    let spt = uniform(20.0, 8);
    let lay = sand();
    let ok = pile(0.4, &spt, &lay);
    let err = pile_capacity_decourt(&ok, 10.0).unwrap_err();
    assert!(err.0.contains("deepest SPT"));
    assert!(pile_capacity_decourt(&ok, 9.0).is_ok());
    let empty = json!([]);
    let bad_depth = json!([{"depth": -1, "n": 5}]);
    let bad_n = json!([{"depth": 1, "n": -5}]);
    let bad_layer = json!([{"top": 5, "base": 2, "uscs": "SP"}]);
    let cases: Vec<(PileArgs, f64)> = vec![
        (
            PileArgs {
                diameter: -0.4,
                ..ok
            },
            6.0,
        ),
        (ok, 0.0),
        (
            PileArgs {
                pile_type: "screw",
                ..ok
            },
            6.0,
        ),
        (PileArgs { spt: &empty, ..ok }, 6.0),
        (
            PileArgs {
                layers: &empty,
                ..ok
            },
            6.0,
        ),
        (PileArgs { fs_tip: 0.0, ..ok }, 6.0),
        (
            PileArgs {
                spt: &bad_depth,
                ..ok
            },
            6.0,
        ),
        (PileArgs { spt: &bad_n, ..ok }, 6.0),
        (
            PileArgs {
                layers: &bad_layer,
                ..ok
            },
            6.0,
        ),
    ];
    for (args, length) in cases {
        assert!(pile_capacity_decourt(&args, length).is_err());
    }
}

#[test]
fn pile_profile() {
    let (spt, lay) = (uniform(20.0, 12), sand());
    let res = pile_capacity_profile(&pile(0.4, &spt, &lay)).unwrap();
    let rows = res["profile"].as_array().unwrap();
    let lengths: Vec<f64> = rows.iter().map(|r| f(&r["length"])).collect();
    assert_eq!(lengths, (2..13).map(|x| x as f64).collect::<Vec<_>>());
    let q: Vec<f64> = rows.iter().map(|r| f(&r["Qallow"])).collect();
    assert!(q.windows(2).all(|w| w[1] > w[0]));
    let ten = rows.iter().find(|r| f(&r["length"]) == 10.0).unwrap();
    assert!(approx(f(&ten["Qp"]), 1005.3, 0.05));
    assert!(has_prelim(&res));
    json_ok(&res);
    let one = json!([{"depth": 1, "n": 5}]);
    assert!(pile_capacity_profile(&pile(0.4, &one, &lay)).is_err());
}

// --------------------------------------------------------------------------- C) consolidation

fn layers_nc() -> Value {
    json!([
        {"top": 0, "base": 2, "gamma": 18, "Cc": 0, "e0": 0.6},
        {"top": 2, "base": 3, "gamma": 17, "Cc": 0.3, "e0": 1.0},
    ])
}

fn settle<'a>(layers: &'a Value, q: f64, b: f64, l: Option<f64>, df: f64) -> SettlementArgs<'a> {
    SettlementArgs {
        layers,
        q,
        b,
        l,
        df,
        gw_depth: None,
    }
}

#[test]
fn consolidation_nc_hand_calc() {
    let lay = layers_nc();
    let res = consolidation_settlement(&settle(&lay, 100.0, 2.0, Some(2.0), 1.0)).unwrap();
    let s0: f64 = 18.0 * 2.0 + 17.0 * 0.5;
    let ds = 100.0 * 2.0 * 2.0 / ((2.0 + 1.5) * (2.0 + 1.5));
    let s = 0.3 * 1.0 / (1.0 + 1.0) * ((s0 + ds) / s0).log10();
    let clay: Vec<&Value> = res["sublayers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["layer"] == 1)
        .collect();
    assert_eq!(clay.len(), 1);
    assert!(approx(f(&clay[0]["sigma_v0_eff"]), s0, 0.05));
    assert!(approx(f(&clay[0]["delta_sigma"]), ds, 0.05));
    assert!(approx(f(&res["total_settlement_mm"]), s * 1000.0, 0.1));
    assert!(approx(s * 1000.0, 35.8, 0.1));
    assert!(has_prelim(&res));
    json_ok(&res);
}

#[test]
fn consolidation_strip_with_water_two_sublayers() {
    let lay = json!([{"top": 0, "base": 2, "gamma": 18, "gamma_sat": 20, "Cc": 0.4, "e0": 1.2}]);
    let res = consolidation_settlement(&SettlementArgs {
        gw_depth: Some(0.5),
        ..settle(&lay, 50.0, 1.5, None, 0.0)
    })
    .unwrap();
    let mut expected = 0.0;
    for mid in [0.5, 1.5] {
        let s0: f64 = 18.0 * 0.5 + (20.0 - 9.81) * (mid - 0.5);
        let ds = 50.0 * 1.5 / (1.5 + mid);
        expected += 0.4 * 1.0 / 2.2 * ((s0 + ds) / s0).log10();
    }
    assert_eq!(res["sublayers"].as_array().map(Vec::len), Some(2));
    assert!(approx(
        f(&res["total_settlement_mm"]),
        expected * 1000.0,
        0.1
    ));
}

#[test]
fn consolidation_oc_less_than_nc_and_mixed_branch() {
    let nc_l = layers_nc();
    let mut oc_l = layers_nc();
    oc_l[1]["sigma_p"] = json!(200);
    let nc = consolidation_settlement(&settle(&nc_l, 100.0, 2.0, Some(2.0), 1.0)).unwrap();
    let oc = consolidation_settlement(&settle(&oc_l, 100.0, 2.0, Some(2.0), 1.0)).unwrap();
    assert!(f(&oc["total_settlement_mm"]) < f(&nc["total_settlement_mm"]));
    let s0: f64 = 44.5;
    let ds = 400.0 / 3.5f64.powi(2);
    assert!(approx(
        f(&oc["total_settlement_mm"]),
        0.06 / 2.0 * ((s0 + ds) / s0).log10() * 1000.0,
        0.1
    ));
    let mut mixed_l = layers_nc();
    mixed_l[1]["sigma_p"] = json!(60);
    mixed_l[1]["Cr"] = json!(0.05);
    let mixed = consolidation_settlement(&settle(&mixed_l, 100.0, 2.0, Some(2.0), 1.0)).unwrap();
    let exp = 0.05 / 2.0 * (60.0 / s0).log10() + 0.3 / 2.0 * ((s0 + ds) / 60.0).log10();
    assert!(approx(f(&mixed["total_settlement_mm"]), exp * 1000.0, 0.1));
    let subs = mixed["sublayers"].as_array().unwrap();
    assert_eq!(subs[subs.len() - 1]["state"], "OC->NC");
}

#[test]
fn consolidation_stress_decreases_with_depth() {
    let lay = json!([{"top": 0, "base": 10, "gamma": 17, "Cc": 0.3, "e0": 1.0}]);
    let res = consolidation_settlement(&settle(&lay, 80.0, 2.0, Some(3.0), 1.0)).unwrap();
    let subs = res["sublayers"].as_array().unwrap();
    let ds: Vec<f64> = subs.iter().map(|r| f(&r["delta_sigma"])).collect();
    assert_eq!(ds.len(), 9);
    assert!(ds.windows(2).all(|w| w[1] < w[0]));
    assert!(subs.iter().all(|r| f(&r["thickness"]) <= 1.0));
}

#[test]
fn consolidation_zero_load_and_errors() {
    let nc = layers_nc();
    let res = consolidation_settlement(&settle(&nc, 0.0, 2.0, None, 0.0)).unwrap();
    assert_eq!(f(&res["total_settlement_mm"]), 0.0);
    let l_top1 = json!([{"top": 1, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 1}]);
    let l_gap = json!([{"top": 0, "base": 1, "gamma": 18, "Cc": 0.3, "e0": 1},
                       {"top": 1.5, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 1}]);
    let l_cc = json!([{"top": 0, "base": 3, "gamma": 18, "Cc": -0.1, "e0": 1}]);
    let l_e0 = json!([{"top": 0, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 0}]);
    let l_sp = json!([{"top": 0, "base": 3, "gamma": 18, "Cc": 0.3, "e0": 1, "sigma_p": -5}]);
    let l_g9 = json!([{"top": 0, "base": 3, "gamma": 9, "Cc": 0.3, "e0": 1}]);
    let cases = [
        settle(&nc, -10.0, 2.0, None, 0.0),
        settle(&nc, 10.0, 0.0, None, 0.0),
        settle(&nc, 10.0, 2.0, Some(1.0), 0.0),
        settle(&nc, 10.0, 2.0, None, 5.0),
        settle(&l_top1, 10.0, 2.0, None, 0.0),
        settle(&l_gap, 10.0, 2.0, None, 0.0),
        settle(&l_cc, 10.0, 2.0, None, 0.0),
        settle(&l_e0, 10.0, 2.0, None, 0.0),
        settle(&l_sp, 10.0, 2.0, None, 0.0),
        SettlementArgs {
            gw_depth: Some(0.0),
            ..settle(&l_g9, 10.0, 2.0, None, 0.0)
        },
    ];
    for case in cases {
        assert!(consolidation_settlement(&case).is_err());
    }
}

#[test]
fn settlement_form_rows_are_read_as_numbers() {
    // The form sends strings; the Python module rejects them (see settlement_layers_from_form).
    let form = json!([{"top": "0", "base": "3", "gamma": "17", "gamma_sat": "", "Cc": "0.3", "Cr": "", "e0": "1", "sigma_p": ""}]);
    let raw = consolidation_settlement(&settle(&form, 100.0, 2.0, Some(2.0), 1.5)).unwrap_err();
    assert_eq!(raw.0, "layers[0].top must be a number");
    let rows = settlement_layers_from_form(&form);
    let res = consolidation_settlement(&settle(&rows, 100.0, 2.0, Some(2.0), 1.5)).unwrap();
    assert!(f(&res["total_settlement_mm"]) > 0.0);
}

// --------------------------------------------------------------------------- D) liquefaction

#[test]
fn crr_msf_rd_values() {
    let n: f64 = 15.0;
    let expected =
        (n / 14.1 + (n / 126.0).powi(2) - (n / 23.6).powi(3) + (n / 25.4).powi(4) - 2.8).exp();
    let crr = crr_7p5_idriss_boulanger(15.0).unwrap();
    assert!(approx(crr, 0.156, 0.003));
    assert!((crr - expected).abs() <= 1e-9 * expected.abs());
    assert_eq!(crr_7p5_idriss_boulanger(40.0).unwrap(), 2.0);
    for n1 in [5.0, 15.0, 25.0, 35.0] {
        assert!(approx(msf_idriss_boulanger(n1, 7.5).unwrap(), 1.0, 0.01));
    }
    assert!(msf_idriss_boulanger(20.0, 6.0).unwrap() > 1.0);
    assert!(approx(rd_idriss_boulanger(0.0, 7.5).unwrap(), 1.0, 0.01));
    let (r10, r5) = (
        rd_idriss_boulanger(10.0, 7.5).unwrap(),
        rd_idriss_boulanger(5.0, 7.5).unwrap(),
    );
    assert!(r10 < r5 && r5 < 1.0);
}

struct Hand {
    ncs: f64,
    csr: f64,
    fs: f64,
}

/// Independent hand implementation for one SPT (CE = CB = CS = 1).
#[allow(clippy::too_many_arguments)]
fn ib_hand(n: f64, z: f64, sv: f64, sve: f64, fc: f64, amax: f64, m: f64, rod_extra: f64) -> Hand {
    let rod = z + rod_extra;
    let cr = if rod < 3.0 {
        0.75
    } else if rod < 4.0 {
        0.80
    } else if rod < 6.0 {
        0.85
    } else if rod < 10.0 {
        0.95
    } else {
        1.0
    };
    let n60 = n * cr;
    let dn = (1.63 + 9.7 / (fc + 0.01) - (15.7 / (fc + 0.01)).powi(2)).exp();
    let mut ncs = n60 + dn;
    for _ in 0..200 {
        let mm = 0.784 - 0.0768 * ncs.min(46.0).sqrt();
        let cn = (101.325 / sve).powf(mm).min(1.7);
        ncs = cn * n60 + dn;
    }
    let a = -1.012 - 1.126 * (z / 11.73 + 5.133).sin();
    let b = 0.106 + 0.118 * (z / 11.28 + 5.142).sin();
    let rd = (a + b * m).exp();
    let csr = 0.65 * sv / sve * amax * rd;
    let crr = (ncs / 14.1 + (ncs / 126.0).powi(2) - (ncs / 23.6).powi(3) + (ncs / 25.4).powi(4)
        - 2.8)
        .exp();
    let msf_max = (1.09 + (ncs / 31.5).powi(2)).min(2.2);
    let msf = 1.0 + (msf_max - 1.0) * (8.64 * (-m / 4.0).exp() - 1.325);
    let cs = (1.0 / (18.9 - 2.55 * ncs.sqrt())).min(0.3);
    let ks = (1.0 - cs * (sve / 101.325).ln()).min(1.1);
    Hand {
        ncs,
        csr,
        fs: crr * msf * ks / csr,
    }
}

#[test]
fn liquefaction_loose_sand_and_hand_calc() {
    let layers = json!([{"top": 0, "base": 10, "uscs": "SP", "gamma": 18, "gamma_sat": 19}]);
    let spt = json!([{"depth": 4, "n": 5}]);
    let res = liquefaction_spt(&LiquefactionArgs::new(&spt, &layers, 1.0, 0.3)).unwrap();
    let row = &res["rows"][0];
    let sv = 18.0 * 1.0 + 19.0 * 3.0;
    let sve = sv - 9.81 * 3.0;
    let hand = ib_hand(5.0, 4.0, sv, sve, 5.0, 0.3, 7.5, 1.5);
    assert!(approx(f(&row["sigma_v"]), sv, 0.05));
    assert!(approx(f(&row["sigma_v_eff"]), sve, 0.05));
    assert_eq!(f(&row["CR"]), 0.85);
    assert!(approx(f(&row["N1_60cs"]), hand.ncs, 0.05));
    assert!(approx(f(&row["CSR"]), hand.csr, 0.001));
    assert!(approx(f(&row["FS"]), hand.fs, 0.001));
    assert!(f(&row["FS"]) < 1.0);
    assert_eq!(row["status"], "liquefiable");
    assert_eq!(res["summary"]["n_liquefiable"], 1);
    assert_eq!(f(&res["summary"]["shallowest_liquefiable_depth"]), 4.0);
    assert!(has_prelim(&res));
    json_ok(&res);
}

#[test]
fn liquefaction_skips_and_statuses() {
    let layers = json!([
        {"top": 0, "base": 3, "uscs": "SM"},
        {"top": 3, "base": 8, "uscs": "CH"},
        {"top": 8, "base": 12, "uscs": "SM", "pi": 12},
        {"top": 12, "base": 25, "uscs": "SP"},
    ]);
    let spt = json!([{"depth": 1.5, "n": 4}, {"depth": 5, "n": 3}, {"depth": 10, "n": 5},
                     {"depth": 15, "n": 45}, {"depth": 22, "n": 5}]);
    let res = liquefaction_spt(&LiquefactionArgs::new(&spt, &layers, 2.0, 0.3)).unwrap();
    let rows = res["rows"].as_array().unwrap();
    let status: Vec<&str> = rows.iter().map(|r| r["status"].as_str().unwrap()).collect();
    assert_eq!(status[0], "above water table");
    assert_eq!(status[1], "not susceptible (clay-like behaviour)");
    assert_eq!(status[2], "not susceptible (clay-like behaviour)");
    assert_eq!(status[3], "not liquefiable");
    assert!(rows[3]["remark"].as_str().unwrap().contains("37.5"));
    assert_eq!(status[4], "below 20 m (not evaluated)");
    assert!(rows[0]["FS"].is_null());
    assert_eq!(res["summary"]["n_evaluated"], 1);
    assert!(res["summary"]["shallowest_liquefiable_depth"].is_null());
}

#[test]
fn liquefaction_fines_increase_resistance() {
    let spt = json!([{"depth": 5, "n": 10}]);
    let base = json!([{"top": 0, "base": 10, "uscs": "SP"}]);
    let silty_l = json!([{"top": 0, "base": 10, "uscs": "SP", "fines": 35}]);
    let clean = liquefaction_spt(&LiquefactionArgs::new(&spt, &base, 1.0, 0.25)).unwrap();
    let silty = liquefaction_spt(&LiquefactionArgs::new(&spt, &silty_l, 1.0, 0.25)).unwrap();
    assert!(f(&silty["rows"][0]["N1_60cs"]) > f(&clean["rows"][0]["N1_60cs"]));
    assert!(f(&silty["rows"][0]["FS"]) > f(&clean["rows"][0]["FS"]));
    let fc: f64 = 35.0;
    assert!(approx(
        f(&silty["rows"][0]["delta_n1_60"]),
        (1.63 + 9.7 / (fc + 0.01) - (15.7 / (fc + 0.01)).powi(2)).exp(),
        0.01
    ));
}

#[test]
fn liquefaction_equipment_corrections() {
    let layers = json!([{"top": 0, "base": 15, "uscs": "SP"}]);
    let spt = json!([{"depth": 10, "n": 10}]);
    let res = liquefaction_spt(&LiquefactionArgs {
        energy_ratio: 75.0,
        borehole_diameter_mm: 150.0,
        ..LiquefactionArgs::new(&spt, &layers, 1.0, 0.2)
    })
    .unwrap();
    let row = &res["rows"][0];
    assert_eq!(f(&row["CE"]), 1.25);
    assert_eq!(f(&row["CB"]), 1.05);
    assert_eq!(f(&row["CR"]), 1.0);
    assert!(approx(f(&row["N60"]), 10.0 * 1.25 * 1.05, 0.05));
    let res200 = liquefaction_spt(&LiquefactionArgs {
        borehole_diameter_mm: 200.0,
        ..LiquefactionArgs::new(&spt, &layers, 1.0, 0.2)
    })
    .unwrap();
    assert_eq!(f(&res200["rows"][0]["CB"]), 1.15);
}

#[test]
fn liquefaction_errors() {
    let layers = json!([{"top": 0, "base": 10, "uscs": "SP"}]);
    let spt = json!([{"depth": 4, "n": 5}]);
    let deep = json!([{"depth": 12, "n": 5}]);
    let fines = json!([{"top": 0, "base": 10, "uscs": "SP", "fines": 120}]);
    let top1 = json!([{"top": 1, "base": 10, "uscs": "SP"}]);
    let ok = LiquefactionArgs::new(&spt, &layers, 1.0, 0.3);
    let cases = [
        LiquefactionArgs { amax_g: 0.0, ..ok },
        LiquefactionArgs { amax_g: -0.2, ..ok },
        LiquefactionArgs {
            gw_depth: -1.0,
            ..ok
        },
        LiquefactionArgs {
            magnitude: 12.0,
            ..ok
        },
        LiquefactionArgs {
            energy_ratio: 0.0,
            ..ok
        },
        LiquefactionArgs {
            borehole_diameter_mm: 0.0,
            ..ok
        },
        LiquefactionArgs { spt: &deep, ..ok },
        LiquefactionArgs {
            layers: &fines,
            ..ok
        },
        LiquefactionArgs {
            layers: &top1,
            ..ok
        },
    ];
    for case in cases {
        assert!(liquefaction_spt(&case).is_err());
    }
}

#[test]
fn absurd_depths_are_refused() {
    // Python builds one sublayer per metre and never finishes on such a layer.
    let lay = json!([{"top": 0, "base": 1e12, "gamma": 17, "Cc": 0.3, "e0": 1}]);
    assert_eq!(
        consolidation_settlement(&settle(&lay, 100.0, 2.0, None, 0.0))
            .unwrap_err()
            .0,
        "layers[0].base must be at most 1000"
    );
    let spt = json!([{"depth": 5000, "n": 10}]);
    let sand = sand();
    assert_eq!(
        pile_capacity_profile(&pile(0.4, &spt, &sand))
            .unwrap_err()
            .0,
        "spt[0].depth must be at most 1000"
    );
}
