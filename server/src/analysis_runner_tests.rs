//! The analysis runner against results of the Python server (`tests/fixtures/analysis_runner.json`,
//! written by running `analysis_runner.run` with the same borehole logs, depth data and lab
//! tests), plus the analysis checks of `test_records.py` and `test_tools.py`.

use super::*;

const FIXTURE: &str = include_str!("../tests/fixtures/analysis_runner.json");

/// Borehole data held in memory.
struct World {
    reports: Vec<Record>,
    details: Map<String, Value>,
    lab: Vec<Record>,
}

impl World {
    fn from_fixture(w: &Value) -> Self {
        let objects = |v: &Value| -> Vec<Record> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_object().unwrap().clone())
                .collect()
        };
        World {
            reports: objects(&w["reports"]),
            details: w["details"].as_object().unwrap().clone(),
            lab: objects(&w["lab"]),
        }
    }
}

impl Source for World {
    /// Exact match first, otherwise one case-insensitive match (`storage._find_index`).
    fn get_report(&self, borehole_id: &str) -> AppResult<Option<Record>> {
        let key = |r: &Record| py::strip(&py::str_or_empty(r.get("BoreholeID"))).to_string();
        let wanted = py::strip(borehole_id).to_string();
        if let Some(r) = self.reports.iter().find(|r| key(r) == wanted) {
            return Ok(Some(r.clone()));
        }
        let folded: Vec<&Record> = self
            .reports
            .iter()
            .filter(|r| key(r).to_lowercase() == wanted.to_lowercase())
            .collect();
        Ok(folded.first().map(|r| (*r).clone()))
    }

    fn details(&self, borehole_id: &str) -> AppResult<Value> {
        Ok(self
            .details
            .get(borehole_id)
            .cloned()
            .unwrap_or_else(empty_details))
    }

    fn lab_tests(&self) -> AppResult<Vec<Record>> {
        Ok(self.lab.clone())
    }
}

/// Equal JSON, numbers to 1e-9 relative, key order included.
fn same(a: &Value, b: &Value, path: &str) -> Result<(), String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if x.is_f64() != y.is_f64() {
                return Err(format!("{path}: int/float {x} vs {y}"));
            }
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            if (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1e-300) || x == y {
                Ok(())
            } else {
                Err(format!("{path}: {x} vs {y}"))
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Err(format!("{path}: length {} vs {}", x.len(), y.len()));
            }
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same(p, q, &format!("{path}[{i}]"))?;
            }
            Ok(())
        }
        (Value::Object(x), Value::Object(y)) => {
            let kx: Vec<&String> = x.keys().collect();
            let ky: Vec<&String> = y.keys().collect();
            if kx != ky {
                return Err(format!("{path}: keys {kx:?} vs {ky:?}"));
            }
            for (k, v) in x {
                same(v, &y[k], &format!("{path}.{k}"))?;
            }
            Ok(())
        }
        _ if a == b => Ok(()),
        _ => Err(format!("{path}: {a} vs {b}")),
    }
}

fn fixture() -> (World, Vec<Value>) {
    let data: Value = serde_json::from_str(FIXTURE).unwrap();
    (
        World::from_fixture(&data["world"]),
        data["cases"].as_array().unwrap().clone(),
    )
}

fn run_case(world: &World, kind: &str, inputs: Value) -> AppResult<Value> {
    run_with(kind, inputs.as_object().unwrap(), world)
}

#[test]
fn every_case_matches_the_python_server() {
    let (world, cases) = fixture();
    assert!(cases.len() >= 40);
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let kind = case["kind"].as_str().unwrap();
        let got = run_case(&world, kind, case["inputs"].clone());
        let label = format!("case {i} ({kind})");
        match (case.get("error"), got) {
            (Some(text), Err(err)) => {
                if err.status().as_u16() != 422 || err.detail_text() != text.as_str().unwrap() {
                    failures.push(format!("{label}: error {:?} vs {text}", err.detail_text()));
                }
            }
            (Some(text), Ok(_)) => failures.push(format!("{label}: expected error {text}")),
            (None, Err(err)) => {
                failures.push(format!("{label}: unexpected error {}", err.detail_text()))
            }
            (None, Ok(result)) => {
                if let Err(diff) = same(&result, &case["result"], &label) {
                    failures.push(diff);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `test_records.py::test_analyses_run_from_borehole_and_lab_data`.
#[test]
fn analyses_run_from_borehole_and_lab_data() {
    let (world, _) = fixture();
    let pile = run_case(
        &world,
        "pile",
        json!({"borehole_id": "BH-A", "diameter": 0.4, "length": 10, "pile_type": "bored"}),
    )
    .unwrap();
    assert!(pile["Qallow"].as_f64().unwrap() > 0.0);
    assert!(!pile["profile"].as_array().unwrap().is_empty());
    let notes: Vec<&str> = pile["notes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(notes
        .iter()
        .any(|n| n.contains("sulfate exposure class S2")));
    let liq = run_case(
        &world,
        "liquefaction",
        json!({"borehole_id": "BH-A", "amax_g": 0.35, "magnitude": 7.5}),
    )
    .unwrap();
    assert!(liq["details"]["n_liquefiable"].as_i64().unwrap() >= 1);
    assert!(liq["summary"].as_str().unwrap().contains("liquefiable"));
    let clay = liq["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["depth"] == json!(2.0))
        .unwrap();
    assert_ne!(clay["status"], json!("liquefiable")); // clay layer
    let bearing = run_case(
        &world,
        "bearing",
        json!({"B": 2, "L": 2, "Df": 1, "c": 10, "phi_deg": 28, "gamma": 18}),
    )
    .unwrap();
    assert!(bearing["q_allow"].as_f64().unwrap() > 0.0);
    assert!(bearing["summary"].as_str().unwrap().starts_with("q_allow"));
    let missing = run_case(
        &world,
        "pile",
        json!({"borehole_id": "NOPE", "diameter": 0.4, "length": 5}),
    );
    assert_eq!(missing.unwrap_err().status().as_u16(), 422);
}

/// `test_tools.py::test_analyses_endpoint_new_types` and
/// `test_spt_correction_analysis_uses_borehole`.
#[test]
fn bearing_table_site_class_and_spt_correction() {
    let (world, _) = fixture();
    let body = run_case(
        &world,
        "bearing_table",
        json!({"B_list": "1 2", "Df_list": "1", "c": 5, "phi_deg": 30, "gamma": 18, "fs": 2.5}),
    )
    .unwrap();
    assert_eq!(body["tables"][0]["rows"][0].as_array().unwrap().len(), 3);
    assert!(body["notes"][0].as_str().unwrap().contains("SNI 8460"));
    let site = run_case(
        &world,
        "site_class",
        json!({"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": [{"top": 0, "base": 30, "vs": 250}]}),
    )
    .unwrap();
    assert!(site["summary"].as_str().unwrap().contains("SD"));
    let bad = run_case(&world, "bearing_table", json!({"B_list": "x"}));
    assert_eq!(bad.unwrap_err().status().as_u16(), 422);

    let res = run_case(
        &world,
        "spt_correction",
        json!({"borehole_id": "BH-S1", "energy_ratio": "72", "borehole_diameter_mm": "100",
               "rod_extra_m": "1.5", "sampler_liners": "no"}),
    )
    .unwrap();
    let rows = res["tables"][0]["rows"].as_array().unwrap();
    let soils: Vec<&Value> = rows.iter().map(|r| &r[5]).collect();
    assert_eq!(soils, [&json!("Clay"), &json!("Sand"), &json!("Sand")]);
    assert!(rows[0][16].is_null() && !rows[1][16].is_null()); // (N1)60 only for sand
                                                              // N60 = N·CE·CB·CS·CR, rod 4.5 m
    assert!((rows[0][15].as_f64().unwrap() - 7.0 * 1.2 * 1.0 * 1.2 * 0.85).abs() < 0.01);
    assert_eq!(rows[2][4], json!("Refusal"));
    assert!((rows[2][3].as_f64().unwrap() - 150.0).abs() < 1e-6);
}

#[test]
fn non_object_inputs_are_empty_inputs() {
    let (world, _) = fixture();
    let err = run_with("bearing", &Map::new(), &world).unwrap_err();
    assert_eq!(err.detail_text(), "B is required");
    // The service slot entry point: a list instead of an object is read as no inputs.
    let err = run_with("nothing", &Map::new(), &world).unwrap_err();
    assert_eq!(err.detail_text(), "Choose an analysis type");
}
