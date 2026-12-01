//! The data-checks scenario of `test_client_reports.py::test_data_checks`, on data built here.

use super::*;
use crate::analytics::tests_support::sample_report;

fn rec(v: Value) -> Record {
    match v {
        Value::Object(m) => m,
        _ => Record::new(),
    }
}

/// Public depth data (`details._public`: SPT rows carry `n` and `reported`).
fn public(mut d: Value) -> Value {
    if let Some(tests) = d.get_mut("spt").and_then(Value::as_array_mut) {
        for t in tests {
            let n = int_of(t.get("inc1")) + int_of(t.get("inc2"));
            let pen = t.get("penetration_mm").and_then(Value::as_i64);
            let reported = match pen {
                Some(p) if p < 300 => format!("{n}/{p}mm"),
                _ => format!("N={n}"),
            };
            if let Value::Object(m) = t {
                m.insert("n".into(), json!(n));
                m.insert("reported".into(), json!(reported));
            }
        }
    }
    for key in ["layers", "spt", "samples", "core", "photos"] {
        if let Value::Object(m) = &mut d {
            m.entry(key).or_insert(json!([]));
        }
    }
    d
}

fn world() -> Inputs {
    let mut rows: Vec<Record> = ["BH-01", "BH-02", "BX-09"]
        .iter()
        .map(|id| {
            sample_report(
                json!({"BoreholeID": id, "ProjectName": "Gedung Contoh", "FinalDepth_m": "20"}),
            )
        })
        .collect();
    rows.push(sample_report(
        json!({"BoreholeID": "BH 1", "ProjectName": "Gedung Contoh",
                                   "Latitude": "", "Longitude": "", "FinalDepth_m": "10"}),
    ));
    let body = json!({"layers": [{"top": 0.0, "base": 6.0, "uscs": "CH", "description": "Lempung lunak"},
                                 {"top": 6.0, "base": 20.0, "uscs": "SM"}],
                      "spt": [{"depth": 2.0, "seat": 1, "inc1": 2, "inc2": 2}, {"depth": 8.0, "seat": 5, "inc1": 8, "inc2": 9},
                              {"depth": 14.0, "seat": 9, "inc1": 12, "inc2": 14}],
                      "samples": [{"top": 2.0, "base": 2.5, "type": "U", "ref": "UDS-1"}], "core": []});
    let bh1 = json!({"layers": [{"top": 0.5, "base": 3.0, "uscs": "CL"}, {"top": 4.0, "base": 12.0, "uscs": "SM"}],
                     "spt": [{"depth": 5.0, "seat": 10, "inc1": 3, "inc2": 4}, {"depth": 6.5, "seat": 20, "inc1": 30, "inc2": 40},
                             {"depth": 8.0, "seat": 40, "inc1": 60, "inc2": 55}],
                     "samples": [], "core": []});
    let det = rec(
        json!({"BH 1": public(bh1), "BH-01": public(body.clone()), "BH-02": public(body.clone()),
                         "BX-09": public(body)}),
    );
    let lab_body = json!({"borehole_id": "BH-01", "sample_ref": "UDS-1", "depth_top": 2, "test_type": "atterberg",
                          "status": "done", "tested": "2026-10-20", "results": {"ll": 62, "pl": 27}});
    let mut authorised = rec(lab_body.clone());
    authorised.insert("id".into(), json!("a1"));
    authorised.insert("authorised".into(), json!(true));
    let mut pending = rec(lab_body.clone());
    pending.insert("id".into(), json!("p1"));
    pending.insert("authorised".into(), json!(false));
    let mut other = rec(lab_body);
    other.insert("id".into(), json!("o1"));
    other.insert("borehole_id".into(), json!("BX-09"));
    other.insert("authorised".into(), json!(true));
    let orphan = rec(
        json!({"id": "x1", "borehole_id": "BH-77", "sample_ref": "UDS-9", "depth_top": 1,
                            "test_type": "atterberg", "status": "received"}),
    );
    let wrong_sample =
        rec(json!({"id": "x2", "borehole_id": "bh-02", "sample_ref": "D-9", "status": "received"}));
    let cpt = vec![
        rec(json!({"id": "c1", "test_id": "S-01", "readings": [{"depth": 0.2}, {"depth": 0.4}]})),
        rec(
            json!({"id": "c2", "test_id": "S-EMPTY", "readings": [], "latitude": -6.2, "longitude": 106.8}),
        ),
    ];
    Inputs {
        rows,
        det,
        lab: vec![authorised, pending, other, orphan],
        cpt,
        receipts: vec![wrong_sample],
    }
}

fn texts(out: &Value, key: &str) -> Vec<(String, Value)> {
    out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == key)
        .unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["text"].as_str().unwrap().to_string(), i["vars"].clone()))
        .collect()
}

#[test]
fn data_checks_find_the_problems() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
    let out = run_with(&world(), 0, today);
    assert_eq!(out["days"], json!(0));
    assert_eq!(out["boreholes"], json!(4));
    let keys: Vec<&str> = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, CHECKS.map(|c| c.0));

    let dup = texts(&out, "duplicate_ids");
    assert!(dup.contains(&(
        "{ids} may be the same borehole".into(),
        json!({"ids": "BH 1, BH-01"})
    )));
    let strata_bh1: Vec<String> = texts(&out, "strata")
        .into_iter()
        .filter(|(_, v)| v["id"] == "BH 1")
        .map(|(t, _)| t)
        .collect();
    assert_eq!(
        strata_bh1,
        [
            "{id}: no stratum from 0 to {top} m",
            "{id}: gap between {a} m and {b} m"
        ]
    );
    assert!(texts(&out, "strata").contains(&(
        "{id}: no stratum from 0 to {top} m".into(),
        json!({"id": "BH 1", "top": 0.5})
    )));
    assert!(texts(&out, "too_deep").contains(&(
        "{id}: {what} reach {depth} m, the final depth is {final} m".into(),
        json!({"id": "BH 1", "what": "Strata", "depth": "12", "final": "10"})
    )));
    let spt: Vec<(String, Value)> = texts(&out, "spt")
        .into_iter()
        .filter(|(_, v)| v["id"] == "BH 1")
        .collect();
    assert!(spt.contains(&(
        "{id} at {depth} m: N = {n} without a recorded refusal".into(),
        json!({"id": "BH 1", "depth": "8", "n": 115})
    )));
    assert!(spt
        .iter()
        .any(|(t, v)| t.starts_with("{id}: N jumps") && v["a"] == 7 && v["b"] == 70));
    let location = texts(&out, "location");
    assert!(location.contains(&("{id}: no coordinates".into(), json!({"id": "BH 1"}))));
    assert!(location.contains(&("{id}: no ground elevation".into(), json!({"id": "BH-01"}))));
    assert!(location.contains(&("CPT {id}: no coordinates".into(), json!({"id": "S-01"}))));
    let orphans = texts(&out, "orphans");
    assert!(orphans.iter().any(|(_, v)| v["id"] == "BH-77"));
    assert!(orphans.contains(&(
        "{what} {sample}: sample not in the samples of {id}".into(),
        json!({"what": "Sample receipt", "sample": "D-9", "id": "BH-02"})
    )));
    let unauth = out["checks"][6]["items"].as_array().unwrap();
    assert_eq!(unauth.len(), 1);
    assert_eq!(
        unauth[0]["target"],
        json!({"kind": "lab_test", "id": "p1", "label": "BH-01 UDS-1"})
    );
    assert_eq!(unauth[0]["vars"], json!({"sample": "BH-01 UDS-1", "n": 43}));
    let cpt = out["checks"][7]["items"].as_array().unwrap();
    assert_eq!(cpt.len(), 1);
    assert_eq!(cpt[0]["target"]["label"], json!("S-EMPTY"));
    assert_eq!(cpt[0]["vars"], json!({"id": "S-EMPTY", "n": 0}));
    let total: i64 = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["count"].as_i64().unwrap())
        .sum();
    assert_eq!(out["total"], json!(total));
    // More days allowed: the pending test is no longer listed.
    let later = run_with(&world(), 60, today);
    assert_eq!(later["checks"][6]["count"], json!(0));
}

#[test]
fn ids_and_sample_refs() {
    assert_eq!(norm_id("BH-01"), "bh1");
    assert_eq!(norm_id("BH 1"), "bh1");
    assert_eq!(norm_id("bh01"), "bh1");
    assert_eq!(norm_id("BH-00"), "bh0");
    assert_eq!(ascii_ref(" uds-1 "), "UDS-1");
    assert_eq!(ascii_ref("Ü-1"), "U-1");
    assert_eq!(ascii_ref("ﬁ-2"), "FI-2");
}

#[test]
fn exact_duplicates_and_overlaps() {
    let rows = vec![
        sample_report(json!({"BoreholeID": "BH-5"})),
        sample_report(json!({"BoreholeID": "bh-5"})),
    ];
    let dup = duplicate_ids(&rows);
    assert_eq!(dup[0]["text"], "{id} is used by {n} logs");
    assert_eq!(dup[0]["vars"], json!({"id": "BH-5", "n": 2}));
    let det =
        rec(json!({"BH-5": {"layers": [{"top": 0.0, "base": 5.0}, {"top": 4.0, "base": 30.0}]}}));
    let issues = strata(&rows[..1], &det);
    assert_eq!(
        issues[0]["vars"],
        json!({"id": "BH-5", "a": "0–5 m", "b": "4–30 m"})
    );
}
