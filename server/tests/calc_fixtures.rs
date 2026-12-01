//! Differential test against the Python calculation modules.
//!
//! `server/tools/diff_calc.py` runs the Python functions of calc_field.py, calc_qc.py,
//! cpt_calc.py, geo.py and seismic.py on the worksheet examples, the unit-test inputs and edge
//! variants of them, and writes the inputs with the Python results to
//! `tests/fixtures/calc_cases.json` (the full edge set goes to the file named by the
//! `CALC_FIXTURES` environment variable). This test runs the same inputs through the Rust
//! functions and compares the JSON: text exactly, ints and floats kept apart, floats to 1e-9
//! relative. Cases where Python crashed (a 500) only have to run without a panic here.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{json, Map, Value};
use soilboring_server::calc::{cpt, field, qc, CalcFn};
use soilboring_server::calcbase::{CalcError, Data};
use soilboring_server::{geo, seismic};

fn obj(v: &Value) -> Result<Data, CalcError> {
    v.as_object()
        .cloned()
        .ok_or_else(|| CalcError::new("input is not an object"))
}

fn f(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

fn of(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn value(x: Value) -> Result<Value, CalcError> {
    Ok(json!({ "value": x }))
}

fn num(x: f64) -> Value {
    soilboring_server::calcbase::float(x)
}

fn pairs(v: Option<&Value>) -> Vec<(f64, f64)> {
    v.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|p| {
                    (
                        p[0].as_f64().unwrap_or(f64::NAN),
                        p[1].as_f64().unwrap_or(f64::NAN),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn run(registry: &HashMap<&str, CalcFn>, name: &str, input: &Value) -> Result<Value, CalcError> {
    if let Some(calc) = registry.get(name) {
        return calc(&obj(input)?);
    }
    match name {
        "calc_field.spt_correction" => {
            let header = obj(&input["header"])?;
            let rows: Vec<Map<String, Value>> = input["rows"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .map(|x| x.as_object().cloned().ok_or_else(|| CalcError::new("row")))
                        .collect()
                })
                .unwrap_or(Ok(Vec::new()))?;
            let refs: Vec<&Map<String, Value>> = rows.iter().collect();
            field::spt_correction(&header, &refs)
        }
        "calc_field.parse_angle" => {
            let text = input.get("text");
            let out = field::parse_angle(
                text,
                input["positive"].as_str().unwrap_or(""),
                input["negative"].as_str().unwrap_or(""),
            )?;
            value(out.map_or(Value::Null, num))
        }
        "calc_field.shape_factor" => value(num(field::shape_factor(
            input["condition"].as_str().unwrap_or(""),
            of(input, "length"),
            f(input, "diameter"),
        )?)),
        "calc_field.cb_factor" => value(num(field::cb_factor(of(input, "diameter")))),
        "calc_field.cr_factor" => value(num(field::cr_factor(f(input, "rod")))),
        "calc_qc.cbr_from_dpi" => value(num(qc::cbr_from_dpi(
            f(input, "dpi"),
            input["method"].as_str().unwrap_or(""),
        )?)),
        "calc_qc.speedy_to_dry_basis" => value(num(qc::speedy_to_dry_basis(f(input, "reading"))?)),
        "geo.utm_zone" => value(json!(geo::utm_zone(f(input, "lat"), f(input, "lon")))),
        "geo.to_utm" => {
            let zone = input.get("zone").and_then(Value::as_i64);
            Ok(geo::to_utm(f(input, "lat"), f(input, "lon"), zone)?.to_value())
        }
        "geo.from_utm" => {
            let zone = input["zone"].as_i64().unwrap_or(0);
            let ll = geo::from_utm(
                f(input, "easting"),
                f(input, "northing"),
                zone,
                input["hemisphere"].as_str().unwrap_or("S"),
            )?;
            Ok(json!({"latitude": num(ll.latitude), "longitude": num(ll.longitude)}))
        }
        "geo.dms" => value(json!(geo::dms(
            f(input, "value"),
            input["positive"].as_str().unwrap_or(""),
            input["negative"].as_str().unwrap_or("")
        ))),
        "geo.describe" => {
            value(geo::describe(input.get("lat"), input.get("lon")).unwrap_or(Value::Null))
        }
        "geo.kml" => {
            let points: Vec<geo::KmlPoint> = input["points"]
                .as_array()
                .map(|ps| {
                    ps.iter()
                        .map(|p| geo::KmlPoint {
                            name: p[0].as_str().unwrap_or("").into(),
                            lat: p[1].as_f64().unwrap_or(0.0),
                            lon: p[2].as_f64().unwrap_or(0.0),
                            elevation: p[3].as_f64(),
                            folder: p[4].as_str().unwrap_or("").into(),
                            description: p[5].as_str().unwrap_or("").into(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            value(json!(geo::kml(
                input["name"].as_str().unwrap_or(""),
                &points
            )))
        }
        "seismic.classify" => value(json!(seismic::classify(
            of(input, "vs"),
            of(input, "n"),
            of(input, "su")
        )?)),
        "seismic.design" => {
            let site = input["site"].as_str().unwrap_or("");
            let tl = of(input, "tl").unwrap_or(20.0);
            match seismic::design(site, f(input, "pga"), f(input, "ss"), f(input, "s1"), tl)? {
                None => Ok(json!({"site": site, "fa": null, "fv": null, "fpga": null})),
                Some(d) => Ok(json!({
                    "site": d.site, "fa": num(d.fa), "fv": num(d.fv), "fpga": num(d.fpga), "sms": num(d.sms),
                    "sm1": num(d.sm1), "sds": num(d.sds), "sd1": num(d.sd1), "pga_m": num(d.pga_m), "t0": num(d.t0),
                    "ts": num(d.ts), "curve": d.curve.iter().map(|(t, sa)| json!([num(*t), num(*sa)])).collect::<Vec<_>>(),
                })),
            }
        }
        "seismic.average_over_30m" => {
            let layers: Vec<(f64, f64, f64)> = input["layers"]
                .as_array()
                .map(|ls| {
                    ls.iter()
                        .map(|l| {
                            (
                                l[0].as_f64().unwrap_or(0.0),
                                l[1].as_f64().unwrap_or(0.0),
                                l[2].as_f64().unwrap_or(0.0),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let (avg, covered) = seismic::average_over_30m(&layers);
            value(json!([avg.map_or(Value::Null, num), num(covered)]))
        }
        "seismic.spt_layers" => value(json!(seismic::spt_layers(&pairs(input.get("spt")))
            .iter()
            .map(|(a, b, c)| json!([num(*a), num(*b), num(*c)]))
            .collect::<Vec<_>>())),
        "seismic.site_class_analysis" => {
            seismic::site_class_analysis(&obj(&input["inputs"])?, &pairs(input.get("spt")))
        }
        other => panic!("no Rust function for {other}"),
    }
}

/// Compares Python's JSON with the Rust JSON; `Err` names the first difference.
fn compare(expected: &Value, actual: &Value, path: &str) -> Result<(), String> {
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            let e_int = e.is_i64() || e.is_u64();
            let a_int = a.is_i64() || a.is_u64();
            if e_int != a_int {
                return Err(format!(
                    "{path}: Python {e} but Rust {a} (int and float differ)"
                ));
            }
            let (x, y) = (
                e.as_f64().unwrap_or(f64::NAN),
                a.as_f64().unwrap_or(f64::NAN),
            );
            if e_int {
                if e != a {
                    return Err(format!("{path}: Python {e} but Rust {a}"));
                }
            } else if x != y && (x - y).abs() > 1e-9 * x.abs().max(y.abs()) {
                return Err(format!("{path}: Python {x:?} but Rust {y:?}"));
            }
            Ok(())
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Err(format!(
                    "{path}: Python has {} items but Rust {}",
                    e.len(),
                    a.len()
                ));
            }
            for (i, (x, y)) in e.iter().zip(a).enumerate() {
                compare(x, y, &format!("{path}[{i}]"))?;
            }
            Ok(())
        }
        (Value::Object(e), Value::Object(a)) => {
            let ek: Vec<&String> = e.keys().collect();
            let ak: Vec<&String> = a.keys().collect();
            if ek != ak {
                return Err(format!("{path}: Python keys {ek:?} but Rust keys {ak:?}"));
            }
            for (k, x) in e {
                compare(x, &a[k], &format!("{path}.{k}"))?;
            }
            Ok(())
        }
        (e, a) if e == a => Ok(()),
        (e, a) => Err(format!("{path}: Python {e} but Rust {a}")),
    }
}

fn check_file(path: &PathBuf) -> usize {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let doc: Value = serde_json::from_str(&text).expect("fixture JSON");
    let cases = doc["cases"].as_array().expect("cases");
    let registry: HashMap<&str, CalcFn> = field::registry()
        .into_iter()
        .chain(qc::registry())
        .chain(cpt::registry())
        .collect();
    let mut failures: Vec<String> = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap_or("");
        let fname = case["fn"].as_str().unwrap_or("");
        let expect = &case["expect"];
        let got = std::panic::catch_unwind(|| run(&registry, fname, &case["input"]));
        let Ok(got) = got else {
            failures.push(format!("{fname} [{name}]: Rust panicked"));
            continue;
        };
        if expect.get("crash").is_some() {
            continue; // Python failed with a 500; any answer without a panic is fine
        }
        let outcome = match (expect.get("error"), expect.get("ok"), &got) {
            (Some(msg), _, Err(err)) if msg.as_str() == Some(err.0.as_str()) => Ok(()),
            (Some(msg), _, Err(err)) => Err(format!("error {msg} but Rust error {:?}", err.0)),
            (Some(msg), _, Ok(_)) => Err(format!("error {msg} but Rust gave a result")),
            (None, Some(_), Err(err)) => Err(format!("a result but Rust error {:?}", err.0)),
            (None, Some(want), Ok(out)) => compare(want, out, "$"),
            _ => Err("bad fixture".to_string()),
        };
        if let Err(why) = outcome {
            failures.push(format!("{fname} [{name}]: {why}"));
        }
    }
    if !failures.is_empty() {
        for f in failures.iter().take(40) {
            eprintln!("{f}");
        }
        panic!(
            "{} of {} cases differ from Python ({})",
            failures.len(),
            cases.len(),
            path.display()
        );
    }
    println!("{} cases match Python ({})", cases.len(), path.display());
    cases.len()
}

#[test]
fn calculations_match_python() {
    let committed =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/calc_cases.json");
    let count = check_file(&committed);
    assert!(count > 0);
    if let Ok(full) = std::env::var("CALC_FIXTURES") {
        check_file(&PathBuf::from(full));
    }
}
