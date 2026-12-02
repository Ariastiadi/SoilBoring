//! Port of `backend/tests/test_records.py`: business records (clients, projects, quotations,
//! contracts, field work, lab, invoices).

use base64::Engine as _;
use serde_json::{json, Value};

use crate::common::*;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// `_client(client, headers, name, **extra)`
fn make_client(app: &TestApp, headers: &Headers, name: &str, extra: Value) -> Value {
    let res = app
        .post("/api/records/clients")
        .json(merged(&json!({"name": name, "type": "bumn"}), extra))
        .headers(headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    res.json()
}

/// `_project(client, headers, client_id, code, **extra)`
fn make_project(
    app: &TestApp,
    headers: &Headers,
    client_id: &Value,
    code: &str,
    extra: Value,
) -> Value {
    let body = merged(
        &json!({"code": code, "name": "Tol Contoh", "client_id": client_id, "status": "tender", "contract_value": 500_000_000}),
        extra,
    );
    let res = app
        .post("/api/records/projects")
        .json(body)
        .headers(headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    res.json()
}

fn default_client(app: &TestApp, headers: &Headers) -> Value {
    make_client(app, headers, "PT Waskita Contoh", json!({}))
}

fn default_project(app: &TestApp, headers: &Headers, client_id: &Value) -> Value {
    make_project(app, headers, client_id, "P-01", json!({}))
}

/// Python's `round()` of a float to an integer (half to even).
fn py_round(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        r
    }
}

#[test]
fn test_schemas_and_permissions_per_role() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.make_user("lab@example.com", DEFAULT_PASSWORD, "lab");
    app.make_user("money@example.com", DEFAULT_PASSWORD, "finance");
    let lab = app.login_headers("lab@example.com", "correct-horse-1");
    let schemas = app.get("/api/schemas").headers(&lab).send().json();
    assert!(schemas["lab_tests"]["can_create"] == true && schemas["invoices"]["can_read"] == false);
    assert_eq!(schemas["clients"]["can_create"], false);
    assert_eq!(
        app.post("/api/records/clients")
            .json(json!({"name": "X", "type": "other"}))
            .headers(&lab)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.get("/api/records/invoices").headers(&lab).send().status,
        403
    );
    let finance = app.login_headers("money@example.com", "correct-horse-1");
    assert_eq!(
        app.get("/api/records/invoices")
            .headers(&finance)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.get("/api/records/unknown")
            .headers(&admin_headers)
            .send()
            .status,
        404
    );
}

#[test]
fn test_client_project_crud_references_and_private_values() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let general_headers = app.general_headers();
    let c = default_client(&app, &admin_headers);
    let p = default_project(&app, &admin_headers, &c["id"]);
    assert!(p["status"] == "tender" && p["created_by"] == "admin@example.com");
    let pid = str_of(&p["id"]);
    let cid = str_of(&c["id"]);
    // Field staff see the project but not its contract value, and cannot change it.
    let seen = app
        .get(&format!("/api/records/projects/{pid}"))
        .headers(&general_headers)
        .send()
        .json();
    assert!(seen.get("contract_value").is_none() && seen["_can_edit"] == false);
    assert_eq!(
        app.put(&format!("/api/records/projects/{pid}"))
            .json(seen)
            .headers(&general_headers)
            .send()
            .status,
        403
    );
    // Duplicate code, unknown client, bad option.
    let create = |body: Value| {
        app.post("/api/records/projects")
            .json(body)
            .headers(&admin_headers)
            .send()
            .status
    };
    assert_eq!(
        create(json!({"code": "p-01", "name": "B", "client_id": c["id"], "status": "tender"})),
        409
    );
    assert_eq!(
        create(
            json!({"code": "P-02", "name": "B", "client_id": "0".repeat(16), "status": "tender"})
        ),
        422
    );
    assert_eq!(
        create(json!({"code": "P-03", "name": "B", "client_id": c["id"], "status": "zzz"})),
        422
    );
    // A client with projects cannot be deleted.
    let res = app
        .delete(&format!("/api/records/clients/{cid}"))
        .headers(&admin_headers)
        .send();
    assert!(res.status == 409 && res.detail().contains("Project"));
    // Edit conflict.
    let stale = merged(
        &p,
        json!({"expected_updated_at": "2000-01-01T00:00:00+00:00", "status": "ongoing"}),
    );
    assert_eq!(
        app.put(&format!("/api/records/projects/{pid}"))
            .json(stale)
            .headers(&admin_headers)
            .send()
            .status,
        409
    );
    let fresh = merged(
        &p,
        json!({"expected_updated_at": p["updated_at"], "status": "ongoing"}),
    );
    assert_eq!(
        app.put(&format!("/api/records/projects/{pid}"))
            .json(fresh)
            .headers(&admin_headers)
            .send()
            .json()["status"],
        "ongoing"
    );
    assert_eq!(
        app.delete(&format!("/api/records/projects/{pid}"))
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.delete(&format!("/api/records/clients/{cid}"))
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    let events = app.get("/api/audit").headers(&admin_headers).send().json();
    assert!(events
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "projects.updated"));
}

#[test]
fn test_quote_and_invoice_totals_and_numbers() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let c = default_client(&app, &admin_headers);
    let p = default_project(&app, &admin_headers, &c["id"]);
    let items = json!([{"description": "Pengeboran", "unit": "m", "qty": 30, "unit_price": 450_000},
                       {"description": "SPT", "unit": "titik", "qty": 15, "unit_price": 150_000}]);
    let q = app
        .post("/api/records/quotes")
        .json(
            json!({"project_id": p["id"], "date": "2026-10-01", "status": "draft",
                     "items": items, "discount_pct": 10, "tax_pct": 11}),
        )
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(q["number"], "QUO-2026-001");
    assert_eq!(
        num(&q["subtotal"]),
        py_round((30.0 * 450_000.0 + 15.0 * 150_000.0) * 0.9)
    );
    assert!(
        num(&q["tax"]) == py_round(num(&q["subtotal"]) * 0.11)
            && num(&q["total"]) == num(&q["subtotal"]) + num(&q["tax"])
    );
    let q2 = app
        .post("/api/records/quotes")
        .json(json!({"project_id": p["id"], "date": "2026-11-01", "status": "draft"}))
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(q2["number"], "QUO-2026-002");
    let mut inv = app
        .post("/api/records/invoices")
        .json(json!({
            "project_id": p["id"], "date": "2026-10-05", "due_date": "2026-10-20", "status": "sent",
            "items": [{"description": "Termin 1", "qty": 1, "unit_price": 10_000_000}], "tax_pct": 11, "pph_pct": 2,
            "payments": [{"date": "2026-10-10", "amount": 5_000_000}]}))
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(inv["number"], "INV-2026-001");
    assert!(num(&inv["total"]) == 11_100_000.0 && num(&inv["pph"]) == 200_000.0);
    assert!(
        num(&inv["paid"]) == 5_000_000.0
            && num(&inv["outstanding"]) == 11_100_000.0 - 200_000.0 - 5_000_000.0
    );
    assert_eq!(inv["payment_status"], "partial");
    inv["payments"]
        .as_array_mut()
        .unwrap()
        .push(json!({"date": "2026-10-15", "amount": 5_900_000}));
    inv["expected_updated_at"] = inv["updated_at"].clone();
    let paid = app
        .put(&format!("/api/records/invoices/{}", str_of(&inv["id"])))
        .json(inv)
        .headers(&admin_headers)
        .send()
        .json();
    assert!(num(&paid["outstanding"]) == 0.0 && paid["payment_status"] == "paid");
    // Totals cannot be set from outside.
    let forged = app
        .post("/api/records/invoices")
        .json(
            json!({"project_id": p["id"], "date": "2026-10-05", "status": "draft",
                     "total": 1, "outstanding": 0}),
        )
        .headers(&admin_headers)
        .send()
        .json();
    assert!(num(&forged["total"]) == 0.0 && forged["payment_status"] == "unpaid");
}

#[test]
fn test_field_staff_own_records_and_lab_results() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let general_headers = app.general_headers();
    app.make_general("other@example.com");
    let other = app.login_headers("other@example.com", "correct-horse-1");
    let cpt = app
        .post("/api/records/cpt")
        .json(json!({"test_id": "S-01", "date": "2026-10-01",
                     "readings": [{"depth": 0.2, "qc": 5, "fs": 0.2}, {"depth": "0,4", "qc": 7}]}))
        .headers(&general_headers)
        .send();
    assert_eq!(cpt.status, 201, "{}", cpt.text());
    let body = cpt.json();
    assert_py_eq!(body["readings"][1]["depth"], 0.4);
    let id = str_of(&body["id"]);
    assert_eq!(
        app.put(&format!("/api/records/cpt/{id}"))
            .json(body.clone())
            .headers(&general_headers)
            .send()
            .status,
        200
    );
    assert_eq!(
        app.put(&format!("/api/records/cpt/{id}"))
            .json(body)
            .headers(&other)
            .send()
            .status,
        403
    );
    // Method must belong to the discipline.
    let bad = app
        .post("/api/records/field_activities")
        .json(json!({"code": "L1", "type": "geology", "method": "masw", "date": "2026-10-01"}))
        .headers(&general_headers)
        .send();
    assert_eq!(bad.status, 422);
    let ok = app
        .post("/api/records/field_activities")
        .json(json!({"code": "L1", "type": "geophysics", "method": "masw", "date": "2026-10-01"}))
        .headers(&general_headers)
        .send();
    assert_eq!(ok.status, 201);
    let lab = app
        .post("/api/records/lab_tests")
        .json(json!({"borehole_id": "BH-1", "sample_ref": "UDS-1", "depth_top": 2, "test_type": "atterberg",
                     "status": "done", "results": {"ll": 55, "pl": 25, "junk": 1}}))
        .headers(&admin_headers)
        .send()
        .json();
    assert_py_eq!(lab["results"], json!({"ll": 55.0, "pl": 25.0, "pi": 30.0}));
    assert_eq!(
        app.post("/api/records/lab_tests")
            .json(json!({"borehole_id": "BH-1", "sample_ref": "U", "depth_top": 2, "test_type": "grain_size",
                         "results": {"sand": 140}}))
            .headers(&admin_headers)
            .send()
            .status,
        422
    );
}

#[test]
fn test_files_attach_download_and_cleanup() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let pdf: &[u8] = b"%PDF-1.4 test document";
    let upload = |name: &str, content_type: &str, data: &[u8]| {
        app.post("/api/files")
            .json(json!({"name": name, "content_type": content_type, "data_base64": b64(data)}))
            .headers(&admin_headers)
            .send()
    };
    let res = upload("Kontrak ä.pdf", "application/pdf", pdf);
    assert_eq!(res.status, 201, "{}", res.text());
    let meta = res.json();
    assert_eq!(upload("x.pdf", "application/pdf", b"not a pdf").status, 422);
    assert_eq!(
        upload("x.exe", "application/x-msdownload", b"MZ").status,
        422
    );
    let c = default_client(&app, &admin_headers);
    let p = default_project(&app, &admin_headers, &c["id"]);
    let mut contract = app
        .post("/api/records/contracts")
        .json(
            json!({"number": "K-1", "project_id": p["id"], "date": "2026-10-01", "value": 100,
                     "status": "signed", "files": [{"id": meta["id"]}],
                     "terms": [{"name": "DP", "percent": 30}]}),
        )
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(contract["files"][0]["name"], "Kontrak ä.pdf");
    let file_url = format!("/api/files/{}", str_of(&meta["id"]));
    let got = app.get(&file_url).headers(&admin_headers).send();
    assert!(
        got.status == 200
            && got.content() == pdf
            && got.h("content-disposition").contains("attachment")
    );
    contract["files"] = json!([]);
    app.put(&format!(
        "/api/records/contracts/{}",
        str_of(&contract["id"])
    ))
    .json(contract)
    .headers(&admin_headers)
    .send();
    assert_eq!(
        app.get(&file_url).headers(&admin_headers).send().status,
        404
    );
}

#[test]
fn test_settings_is_a_single_record() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let general_headers = app.general_headers();
    let save = |name: &str, headers: &Headers| {
        app.post("/api/records/settings")
            .json(json!({"company_name": name}))
            .headers(headers)
            .send()
    };
    let first = save("PT Contoh", &admin_headers).json();
    let second = save("PT Contoh Baru", &admin_headers).json();
    assert_eq!(first["id"], second["id"]);
    assert_eq!(
        app.get("/api/records/settings")
            .headers(&general_headers)
            .send()
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(save("X", &general_headers).status, 403);
}

#[test]
fn test_new_roles_can_be_created() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    for role in ["manager", "lab", "finance"] {
        let res = app
            .post("/api/users")
            .json(json!({"email": format!("{role}@example.com"), "password": "correct-horse-1", "role": role}))
            .headers(&admin_headers)
            .send();
        assert!(res.status == 201 && res.json()["role"] == role);
    }
}

#[test]
fn test_analyses_run_from_borehole_and_lab_data() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    app.post("/api/reports")
        .json(sample_report(
            json!({"BoreholeID": "BH-A", "FinalDepth_m": "12", "GroundwaterDepth_m": "1.0"}),
        ))
        .headers(&admin_headers)
        .send();
    let spt: Vec<Value> = [(2, 4), (4, 6), (6, 8), (8, 10), (10, 25), (12, 40)]
        .iter()
        .map(|&(d, n)| json!({"depth": d, "seat": 2, "inc1": n / 2, "inc2": n - n / 2}))
        .collect();
    app.put("/api/details/BH-A")
        .json(json!({
            "layers": [{"top": 0, "base": 4, "uscs": "CL"}, {"top": 4, "base": 12, "uscs": "SP"}],
            "spt": spt,
        }))
        .headers(&admin_headers)
        .send();
    app.post("/api/records/lab_tests")
        .json(json!({"borehole_id": "BH-A", "sample_ref": "D-1", "depth_top": 6, "test_type": "grain_size",
                     "status": "done", "results": {"sand": 95, "silt": 3, "clay": 2}}))
        .headers(&admin_headers)
        .send();
    let run = |body: Value| {
        app.post("/api/analyses/run")
            .json(body)
            .headers(&admin_headers)
            .send()
    };
    let pile = run(
        json!({"type": "pile", "inputs": {"borehole_id": "BH-A", "diameter": 0.4, "length": 10, "pile_type": "bored"}}),
    );
    assert_eq!(pile.status, 200, "{}", pile.text());
    let pile = pile.json();
    assert!(num(&pile["Qallow"]) > 0.0 && !pile["profile"].as_array().unwrap().is_empty());
    let liq = run(json!({"type": "liquefaction", "inputs": {"borehole_id": "BH-A", "amax_g": 0.35, "magnitude": 7.5}})).json();
    assert!(
        num(&liq["details"]["n_liquefiable"]) >= 1.0
            && str_of(&liq["summary"]).contains("liquefiable")
    );
    let row_at_2 = liq["rows"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|r| r["depth"].as_f64() == Some(2.0))
        .unwrap();
    assert_ne!(row_at_2["status"], "liquefiable"); // clay layer
    let bearing = run(json!({"type": "bearing", "inputs": {"B": 2, "L": 2, "Df": 1, "c": 10, "phi_deg": 28, "gamma": 18}})).json();
    assert!(num(&bearing["q_allow"]) > 0.0 && str_of(&bearing["summary"]).starts_with("q_allow"));
    assert_eq!(
        run(
            json!({"type": "pile", "inputs": {"borehole_id": "NOPE", "diameter": 0.4, "length": 5}})
        )
        .status,
        422
    );
    let saved = app
        .post("/api/records/analyses")
        .json(json!({"title": "Daya dukung", "type": "bearing",
                     "inputs": {"B": 2, "L": 2, "Df": 1, "c": 10, "phi_deg": 28, "gamma": 18}}))
        .headers(&admin_headers)
        .send();
    assert_eq!(saved.status, 201, "{}", saved.text());
    let saved = saved.json();
    assert_py_eq!(saved["results"]["q_allow"], bearing["q_allow"]);
    assert_eq!(saved["summary"], bearing["summary"]);
}
