//! Port of `backend/tests/test_details.py`: depth data, photos and the activity log.

use base64::Engine as _;
use serde_json::{json, Value};
use soilboring_server::{audit, details};

use crate::common::*;

const JPEG_HEAD: &[u8] = b"\xff\xd8\xff\xe0";

fn jpeg() -> Vec<u8> {
    let mut out = JPEG_HEAD.to_vec();
    out.extend(std::iter::repeat_n(b'0', 200));
    out
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// `_log(client, headers, **overrides)`
fn log(app: &TestApp, headers: &Headers, overrides: Value) {
    let res = app
        .post("/api/reports")
        .json(sample_report(overrides))
        .headers(headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
}

fn put_details(app: &TestApp, id: &str, body: Value, headers: &Headers) -> TestResponse {
    app.put(&format!("/api/details/{id}"))
        .json(body)
        .headers(headers)
        .send()
}

/// `details.DetailsIn.model_validate(data)`
fn details_in(data: Value) -> details::DetailsIn {
    details::details_in(data.as_object().expect("object")).expect("valid depth data")
}

#[test]
fn test_depth_data_roundtrip_and_validation() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-7"}));
    let body = json!({
        "layers": [{"top": 2, "base": 5, "uscs": "sm"}, {"top": 0, "base": 2, "uscs": "CH", "description": "Lempung"}],
        "spt": [{"depth": 3, "seat": 2, "inc1": 5, "inc2": 6}],
        "samples": [{"top": 1, "base": 1.5, "type": "U", "ref": "U1"}],
        "core": [],
    });
    let res = put_details(&app, "bh-7", body.clone(), &admin_headers);
    assert_eq!(res.status, 200, "{}", res.text());
    let data = app
        .get("/api/details/BH-7")
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(data["borehole_id"], "BH-7");
    let tops: Vec<f64> = data["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| num(&l["top"]))
        .collect();
    assert_eq!(tops, [0.0, 2.0]); // sorted
    assert_eq!(data["layers"][1]["uscs"], "SM");
    assert!(num(&data["spt"][0]["n"]) == 11.0 && data["spt"][0]["reported"] == "N=11");
    let bad = merged(
        &body,
        json!({"layers": [{"top": 0, "base": 3}, {"top": 2, "base": 5}]}),
    );
    assert_eq!(put_details(&app, "BH-7", bad, &admin_headers).status, 422);
    let bad = merged(
        &body,
        json!({"core": [{"top": 1, "base": 2, "tcr": 50, "scr": 60}]}),
    );
    assert_eq!(put_details(&app, "BH-7", bad, &admin_headers).status, 422);
    let bad = merged(&body, json!({"samples": [{"top": 1, "type": "ZZ"}]}));
    assert_eq!(put_details(&app, "BH-7", bad, &admin_headers).status, 422);
    assert_eq!(
        app.get("/api/details/NOPE")
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
}

#[test]
fn test_only_owner_or_admin_edits_depth_data_and_photos() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-8"}));
    let (email, password) = app.make_user("op@example.com", DEFAULT_PASSWORD, "general");
    let other = app.login_headers(&email, &password);
    assert_eq!(
        app.get("/api/details/BH-8").headers(&other).send().status,
        200
    );
    assert_eq!(
        put_details(&app, "BH-8", json!({"layers": []}), &other).status,
        403
    );
    let photo =
        json!({"borehole_id": "BH-8", "content_type": "image/jpeg", "data_base64": b64(&jpeg())});
    assert_eq!(
        app.post("/api/photos")
            .json(photo)
            .headers(&other)
            .send()
            .status,
        403
    );
}

#[test]
fn test_photos_upload_read_delete_and_cleanup() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-9"}));
    let photo = json!({"borehole_id": "BH-9", "content_type": "image/jpeg", "data_base64": b64(&jpeg()),
                       "caption": "Core box 1", "depth": 25});
    let res = app
        .post("/api/photos")
        .json(photo.clone())
        .headers(&admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    let photo_id = str_of(&res.json()["id"]);
    let got = app
        .get(&format!("/api/photos/{photo_id}"))
        .headers(&admin_headers)
        .send();
    assert!(
        got.status == 200
            && got.content() == jpeg().as_slice()
            && got.h("content-type") == "image/jpeg"
    );
    assert_eq!(
        app.get(&format!("/api/photos/{photo_id}")).send().status,
        401
    );
    let fake = merged(&photo, json!({"data_base64": b64(b"not an image")}));
    assert_eq!(
        app.post("/api/photos")
            .json(fake)
            .headers(&admin_headers)
            .send()
            .status,
        422
    );
    assert_eq!(
        app.get("/api/details/BH-9")
            .headers(&admin_headers)
            .send()
            .json()["photos"][0]["caption"],
        "Core box 1"
    );
    // Deleting the log removes its depth data and photos too.
    assert_eq!(
        app.delete("/api/reports/BH-9")
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    assert!(details::read_photo(&photo_id).unwrap().is_none());
    assert_eq!(details::get_details("BH-9").unwrap()["photos"], json!([]));
    assert_eq!(
        app.get("/api/photos/../../etc/passwd")
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
}

#[test]
fn test_activity_log_records_changes() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-10"}));
    app.put("/api/reports/BH-10")
        .json(json!({"Remarks": "baru"}))
        .headers(&admin_headers)
        .send();
    put_details(
        &app,
        "BH-10",
        json!({"layers": [{"top": 0, "base": 1}]}),
        &admin_headers,
    );
    let events = app
        .get("/api/audit?target=BH-10")
        .headers(&admin_headers)
        .send()
        .json();
    let actions = pluck(&events, "action");
    assert_eq!(
        actions[..3],
        ["depth_data.updated", "log.updated", "log.created"]
    );
    assert_eq!(events[1]["changes"]["Remarks"][1], "baru");
    assert_eq!(events[1]["user"], "admin@example.com");
    let (email, password) = app.make_user("op2@example.com", DEFAULT_PASSWORD, "general");
    let other = app.login_headers(&email, &password);
    assert_eq!(app.get("/api/audit").headers(&other).send().status, 403);
    assert_eq!(
        app.get("/api/audit?target=BH-10")
            .headers(&other)
            .send()
            .status,
        200
    );
    let all = audit::list_events(None, None, 200, false).unwrap();
    assert!(all
        .iter()
        .all(|e| !e.to_string().to_lowercase().contains("password")));
}

#[test]
fn test_ai_context_includes_depth_data() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-11"}));
    put_details(
        &app,
        "BH-11",
        json!({
            "layers": [{"top": 0, "base": 4, "uscs": "CH", "description": "Lempung lunak"}],
            "spt": [{"depth": 2, "seat": 1, "inc1": 2, "inc2": 3}, {"depth": 10, "seat": 30, "inc1": 50, "penetration_mm": 90}],
        }),
        &admin_headers,
    );
    let body = app
        .post("/api/ai/prompt")
        .json(json!({"question": "BH-11 strata"}))
        .headers(&admin_headers)
        .send()
        .json();
    let context = str_of(&body["context"]);
    assert!(context.contains("0-4 CH Lempung lunak"), "{context}");
    assert!(context.contains("2:5; 10:50/90mm"), "{context}");
}

#[test]
fn test_account_events_are_not_visible_through_a_borehole_named_like_an_email() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let (email, password) = app.make_user("snoop@example.com", DEFAULT_PASSWORD, "general");
    let other = app.login_headers(&email, &password);
    app.make_general("victim@example.com");
    app.put("/api/users/victim@example.com/password")
        .json(json!({"password": "reset-by-admin"}))
        .headers(&admin_headers)
        .send();
    assert_eq!(
        app.post("/api/reports")
            .json(sample_report(json!({"BoreholeID": "victim@example.com"})))
            .headers(&other)
            .send()
            .status,
        201
    );
    let events = app
        .get("/api/audit?target=VICTIM@example.com")
        .headers(&other)
        .send()
        .json();
    assert_eq!(pluck(&events, "action"), ["log.created"]);
}

#[test]
fn test_nan_and_tiny_or_duplicate_depths_are_rejected() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-N"}));
    let res = app
        .put("/api/details/BH-N")
        .body("application/json", r#"{"layers":[{"top":NaN,"base":2}]}"#)
        .headers(&admin_headers)
        .header("Content-Type", "application/json")
        .send();
    assert_eq!(res.status, 422);
    assert_eq!(
        put_details(
            &app,
            "BH-N",
            json!({"layers": [{"top": 1.001, "base": 1.003}]}),
            &admin_headers
        )
        .status,
        422
    );
    let spt =
        json!([{"depth": 1.501, "seat": 1, "inc1": 1}, {"depth": 1.504, "seat": 1, "inc1": 1}]);
    assert_eq!(
        put_details(&app, "BH-N", json!({"spt": spt}), &admin_headers).status,
        422
    );
    let same = json!([{"top": 1, "type": "D", "ref": "é1"}, {"top": 2, "type": "D", "ref": "E1"}]);
    assert_eq!(
        put_details(&app, "BH-N", json!({"samples": same}), &admin_headers).status,
        422
    );
}

#[test]
fn test_concurrent_edit_is_refused_instead_of_lost() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-C"}));
    let first = put_details(
        &app,
        "BH-C",
        json!({"layers": [{"top": 0, "base": 1}]}),
        &admin_headers,
    )
    .json();
    let stamp = first["updated_at"].clone();
    let ok = put_details(
        &app,
        "BH-C",
        json!({"layers": [{"top": 0, "base": 2}], "expected_updated_at": stamp}),
        &admin_headers,
    );
    assert_eq!(ok.status, 200);
    let stale = put_details(
        &app,
        "BH-C",
        json!({"layers": [{"top": 0, "base": 3}], "expected_updated_at": stamp}),
        &admin_headers,
    );
    assert_eq!(stale.status, 409);
}

#[test]
fn test_recreated_id_starts_without_old_depth_data() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-R"}));
    let layers = json!({"layers": [{"top": 0, "base": 1}]});
    details::save_details("BH-R", &details_in(layers.clone()), "x@example.com").unwrap();
    app.delete("/api/reports/BH-R")
        .headers(&admin_headers)
        .send();
    // stray leftover
    details::save_details("BH-R", &details_in(layers), "x@example.com").unwrap();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-R"}));
    assert_eq!(
        app.get("/api/details/BH-R")
            .headers(&admin_headers)
            .send()
            .json()["layers"],
        json!([])
    );
}

#[test]
fn test_depth_overview_lists_compact_depth_data() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    log(&app, &admin_headers, json!({"BoreholeID": "BH-OV"}));
    put_details(
        &app,
        "BH-OV",
        json!({"layers": [{"top": 0, "base": 4, "uscs": "CL"}],
               "spt": [{"depth": 1.5, "seat": 2, "inc1": 3, "inc2": 4}]}),
        &admin_headers,
    );
    let body = app
        .get("/api/depth-overview")
        .headers(&admin_headers)
        .send()
        .json();
    assert_py_eq!(
        body["BH-OV"]["layers"],
        json!([{"top": 0, "base": 4, "uscs": "CL"}])
    );
    assert_py_eq!(body["BH-OV"]["spt"], json!([{"depth": 1.5, "n": 7}]));
    assert_py_eq!(body["BH-OV"]["photos"], json!(0));
    assert_eq!(app.get("/api/depth-overview").send().status, 401);
}
