//! Differential test of the engineering analyses against the Python implementation.
//!
//! `server/tools/diff_eng.py` runs the Python functions on the interface defaults, published
//! examples, edge inputs and seeded random inputs and writes the inputs with the Python results
//! (or error messages) to `tests/fixtures/eng_diff.json`. This test runs the same inputs through
//! the Rust functions and requires the same JSON: the same keys in the same order, the same
//! strings, integers where Python has integers, and floats equal to 1e-9 relative. The only
//! value left out is the slope search's wall-clock time.

use serde_json::{json, Map, Value};
use soilboring_server::calcbase::{float, CalcResult};
use soilboring_server::eng::engineering::{
    self as eng, BearingArgs, LiquefactionArgs, PileArgs, SettlementArgs,
};
use soilboring_server::eng::{slope, wall};

const FIXTURE: &str = include_str!("fixtures/eng_diff.json");
const REL: f64 = 1e-9;

/// A fixture number: plain JSON numbers, or {"$f": "nan" | "inf" | "-inf"}.
fn f(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Object(o)) => match o.get("$f").and_then(Value::as_str) {
            Some("inf") => f64::INFINITY,
            Some("-inf") => f64::NEG_INFINITY,
            _ => f64::NAN,
        },
        other => panic!("not a number in the fixture: {other:?}"),
    }
}

/// An optional number: a missing key takes the Python default, null is `None`.
fn fo(args: &Map<String, Value>, key: &str, default: Option<f64>) -> Option<f64> {
    match args.get(key) {
        None => default,
        Some(Value::Null) => None,
        v => Some(f(v)),
    }
}

fn fd(args: &Map<String, Value>, key: &str, default: f64) -> f64 {
    fo(args, key, Some(default)).unwrap_or(f64::NAN)
}

fn obj(v: &Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    }
}

fn call(func: &str, args: &Map<String, Value>) -> CalcResult<Value> {
    let a = |k: &str| f(args.get(k));
    let null = Value::Null;
    let list = |k: &str| args.get(k).unwrap_or(&null);
    match func {
        "bearing_capacity_factors" => eng::bearing_capacity_factors(a("phi_deg")).map(|x| x.to_value()),
        "bearing_capacity_shallow" => eng::bearing_capacity_shallow(&BearingArgs {
            b: a("B"),
            l: fo(args, "L", None),
            df: a("Df"),
            c: a("c"),
            phi_deg: a("phi_deg"),
            gamma: a("gamma"),
            gw_depth: fo(args, "gw_depth", None),
            gamma_sat: fo(args, "gamma_sat", None),
            fs: fd(args, "fs", 3.0),
        }),
        "pile_capacity_decourt" | "pile_capacity_profile" => {
            let p = PileArgs {
                diameter: a("diameter"),
                spt: list("spt"),
                layers: list("layers"),
                pile_type: args.get("pile_type").and_then(Value::as_str).unwrap_or("driven"),
                fs_shaft: fd(args, "fs_shaft", 2.5),
                fs_tip: fd(args, "fs_tip", 2.5),
            };
            if func == "pile_capacity_decourt" {
                eng::pile_capacity_decourt(&p, a("length"))
            } else {
                eng::pile_capacity_profile(&p)
            }
        }
        "consolidation_settlement" => eng::consolidation_settlement(&SettlementArgs {
            layers: list("layers"),
            q: a("q"),
            b: a("B"),
            l: fo(args, "L", None),
            df: fd(args, "Df", 0.0),
            gw_depth: fo(args, "gw_depth", None),
        }),
        "liquefaction_spt" => eng::liquefaction_spt(&LiquefactionArgs {
            magnitude: fd(args, "magnitude", 7.5),
            energy_ratio: fd(args, "energy_ratio", 60.0),
            borehole_diameter_mm: fd(args, "borehole_diameter_mm", 100.0),
            rod_extra_m: fd(args, "rod_extra_m", 1.5),
            sampler_liners: args.get("sampler_liners").and_then(Value::as_bool).unwrap_or(false),
            ..LiquefactionArgs::new(list("spt"), list("layers"), a("gw_depth"), a("amax_g"))
        }),
        "crr_7p5_idriss_boulanger" => eng::crr_7p5_idriss_boulanger(a("n1_60cs")).map(float),
        "msf_idriss_boulanger" => eng::msf_idriss_boulanger(a("n1_60cs"), a("magnitude")).map(float),
        "rd_idriss_boulanger" => eng::rd_idriss_boulanger(a("depth"), a("magnitude")).map(float),
        "decourt_soil_class" => Ok(eng::decourt_soil_class(args.get("uscs").and_then(Value::as_str))
            .map_or(Value::Null, |c| Value::String(c.into()))),
        "rankine_ka" => wall::rankine_ka(a("phi"), a("beta")).map(float),
        "rankine_kp" => Ok(float(wall::rankine_kp(a("phi")))),
        "mazindrani_ka" => wall::mazindrani_ka(a("phi"), a("beta"), a("c"), a("sigma_v")).map(float),
        "mononobe_okabe_kae" => {
            wall::mononobe_okabe_kae(a("phi"), a("delta"), a("theta"), a("alpha"), a("kh"), a("kv")).map(float)
        }
        "base_bearing" => wall::base_bearing(a("c"), a("phi_deg"), a("gamma"), a("depth"), a("b_eff"), a("incl_deg")).map(|b| {
            json!({"qu": float(b.qu), "Nc": float(b.nc), "Nq": float(b.nq), "Ngamma": float(b.ngamma), "Fcd": float(b.fcd),
                   "Fqd": float(b.fqd), "Fci": float(b.fci), "Fgi": float(b.fgi), "q": float(b.q)})
        }),
        "infinite_slope" => {
            let r = slope::infinite_slope(a("c"), a("phi_deg"), a("gamma"), a("gamma_sat"), a("beta_deg"), a("z"), a("m"), a("kh"));
            Ok(json!({"FS": float(r.fs), "sigma_n_eff": float(r.sigma_n_eff), "tau": float(r.tau), "u": float(r.u)}))
        }
        "classify" => Ok(Value::String(
            slope::classify(a("fs"), args.get("seismic").and_then(Value::as_bool).unwrap_or(false)).into(),
        )),
        "wall.analyse" => wall::analyse(args),
        "slope.analyse" => slope::analyse(args),
        other => panic!("unknown function in the fixture: {other}"),
    }
}

#[derive(Default)]
struct Stats {
    floats: usize,
    exact: usize,
    max_rel: f64,
}

/// Compares `got` with `want`; returns the first difference as "path: message".
fn compare(path: &str, got: &Value, want: &Value, stats: &mut Stats) -> Result<(), String> {
    match (got, want) {
        (Value::Number(g), Value::Number(w)) => {
            if g.is_f64() != w.is_f64() {
                return Err(format!("{path}: int/float mismatch {got} vs {want}"));
            }
            if !w.is_f64() {
                return if g == w {
                    Ok(())
                } else {
                    Err(format!("{path}: {got} != {want}"))
                };
            }
            let (g, w) = (
                g.as_f64().unwrap_or(f64::NAN),
                w.as_f64().unwrap_or(f64::NAN),
            );
            stats.floats += 1;
            if g == w {
                stats.exact += 1;
                return Ok(());
            }
            let rel = (g - w).abs() / g.abs().max(w.abs());
            stats.max_rel = stats.max_rel.max(rel);
            if rel <= REL {
                Ok(())
            } else {
                Err(format!("{path}: {g:?} != {w:?} (relative {rel:e})"))
            }
        }
        (Value::Array(g), Value::Array(w)) => {
            if g.len() != w.len() {
                return Err(format!("{path}: length {} != {}", g.len(), w.len()));
            }
            for (i, (a, b)) in g.iter().zip(w).enumerate() {
                compare(&format!("{path}[{i}]"), a, b, stats)?;
            }
            Ok(())
        }
        (Value::Object(g), Value::Object(w)) => {
            let gk: Vec<&String> = g.keys().collect();
            let wk: Vec<&String> = w.keys().collect();
            if gk != wk {
                return Err(format!("{path}: keys {gk:?} != {wk:?}"));
            }
            // The slope search time is wall-clock time; everything else must match.
            if w.get("label") == Some(&json!("Search time")) {
                return Ok(());
            }
            for (k, v) in w {
                compare(&format!("{path}.{k}"), &g[k], v, stats)?;
            }
            Ok(())
        }
        _ => {
            if got == want {
                Ok(())
            } else {
                Err(format!("{path}: {got} != {want}"))
            }
        }
    }
}

#[test]
fn engineering_matches_python() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is valid JSON");
    let cases = fixture["cases"].as_array().expect("fixture has cases");
    let mut stats = Stats::default();
    let mut failures: Vec<String> = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap_or("?");
        let args = obj(&case["args"]);
        let got = call(case["fn"].as_str().unwrap_or(""), &args);
        let outcome = match (&got, case.get("ok"), case.get("error")) {
            (Ok(g), Some(w), _) => compare(name, g, w, &mut stats),
            (Err(e), _, Some(w)) => {
                if Value::String(e.0.clone()) == *w {
                    Ok(())
                } else {
                    Err(format!("{name}: error {:?} != {w}", e.0))
                }
            }
            (Ok(_), None, Some(w)) => {
                Err(format!("{name}: Rust succeeded, Python failed with {w}"))
            }
            (Err(e), Some(_), _) => Err(format!(
                "{name}: Rust failed with {:?}, Python succeeded",
                e.0
            )),
            _ => Err(format!("{name}: malformed fixture case")),
        };
        if let Err(msg) = outcome {
            failures.push(msg);
        }
    }
    eprintln!(
        "{} cases; {} floats compared, {} bit-identical, largest relative difference {:e}",
        cases.len(),
        stats.floats,
        stats.exact,
        stats.max_rel
    );
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
