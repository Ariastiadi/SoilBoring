//! Port of `backend/tests/test_eng_wall_slope.py`: retaining wall and slope stability analyses.
//! The calculation tests are unit tests in `src/eng/wall_tests.rs` and `src/eng/slope_tests.rs`;
//! this module has the API test.

use serde_json::{json, Value};

use crate::common::*;

/// Das, Principles of Foundation Engineering, cantilever retaining wall example (7th ed. Example 8.1).
fn das_wall() -> Value {
    json!({"H": 6.7, "toe": 0.7, "heel": 2.6, "t_top": 0.5, "t_bot": 0.7, "D_base": 0.7, "gamma_c": 23.58, "gamma": 18,
           "phi": 30, "c": 0, "beta": 10, "found_phi": 20, "found_c": 40, "found_gamma": 19, "D_front": 1.5,
           "passive": "yes"})
}

/// Giam & Donald (1989) ACADS problem 1(a).
fn acads_1a() -> Value {
    json!({"mode": "circular", "geometry": "points",
           "surface": [{"x": 20, "y": 25}, {"x": 30, "y": 25}, {"x": 50, "y": 35}, {"x": 70, "y": 35}],
           "layers": [{"gamma": 20, "c": 3, "phi": 19.6}], "depth_limit": 10})
}

#[test]
fn test_api_runs_and_saves_new_analyses() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let res = app
        .post("/api/analyses/run")
        .json(json!({"type": "retaining_wall", "inputs": das_wall()}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(str_of(&res.json()["summary"]).starts_with("FS overturning = 2.98"));
    let res = app
        .post("/api/analyses/run")
        .json(json!({"type": "slope", "inputs": merged(&acads_1a(), json!({"n_slices": 30}))}))
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(
        res.json()["tables"][2]["rows"].as_array().map(Vec::len),
        Some(30)
    );
    let bad = app
        .post("/api/analyses/run")
        .json(json!({"type": "slope", "inputs": {"mode": "circular", "H": 10, "beta": 30}}))
        .headers(&admin_headers)
        .send();
    assert!(bad.status == 422 && bad.detail().contains("soil layer"));
    let saved = app
        .post("/api/records/analyses")
        .json(json!({"title": "Dinding penahan STA 1+200", "type": "retaining_wall", "inputs": das_wall()}))
        .headers(&admin_headers)
        .send();
    assert_eq!(saved.status, 201, "{}", saved.text());
    assert!(
        saved.json()["results"]["status"] == "pass"
            && str_of(&saved.json()["summary"]).starts_with("FS overturning")
    );
}
