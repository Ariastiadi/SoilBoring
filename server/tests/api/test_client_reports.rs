//! Port of `backend/tests/test_client_reports.py`: client reports: templates, versions in the
//! approval flow, the integrity seal and the public verify page, the read-only client role (no
//! leaks), data checks and the dashboard distributions.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use soilboring_server::{docstore, records, seals};

use crate::common::*;

/// `_h(client, email, role)`
fn h(app: &TestApp, email: &str, role: &str) -> Headers {
    let (email, password) = app.make_user(email, DEFAULT_PASSWORD, role);
    app.login_headers(&email, &password)
}

/// `_post(client, entity, body, headers, status=201)`
fn post_status(app: &TestApp, entity: &str, body: Value, headers: &Headers, status: u16) -> Value {
    let res = app
        .post(&format!("/api/records/{entity}"))
        .json(body)
        .headers(headers)
        .send();
    assert_eq!(res.status, status, "{}", res.text());
    res.json()
}

fn post(app: &TestApp, entity: &str, body: Value, headers: &Headers) -> Value {
    post_status(app, entity, body, headers, 201)
}

/// `_put(client, entity, record, changes, headers, status=200)`: the record without its `_`
/// fields and bookkeeping, with the changes over it.
fn put_status(
    app: &TestApp,
    entity: &str,
    record: &Value,
    changes: Value,
    headers: &Headers,
    status: u16,
) -> Value {
    let skip = ["id", "created_at", "created_by", "updated_at", "updated_by"];
    let mut body: Value = record
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| !k.starts_with('_') && !skip.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Map<String, Value>>()
        })
        .unwrap_or_default()
        .into();
    merge(&mut body, changes);
    let res = app
        .put(&format!("/api/records/{entity}/{}", str_of(&record["id"])))
        .json(body)
        .headers(headers)
        .send();
    assert_eq!(res.status, status, "{}", res.text());
    res.json()
}

fn put(app: &TestApp, entity: &str, record: &Value, changes: Value, headers: &Headers) -> Value {
    put_status(app, entity, record, changes, headers, 200)
}

/// `_step(client, report, action, headers, note="", status=200)`
fn step_status(
    app: &TestApp,
    report: &Value,
    action: &str,
    headers: &Headers,
    note: &str,
    status: u16,
) -> Value {
    let res = app
        .post(&format!(
            "/api/records/project_reports/{}/workflow",
            str_of(&report["id"])
        ))
        .json(json!({"action": action, "note": note}))
        .headers(headers)
        .send();
    assert_eq!(res.status, status, "{}", res.text());
    res.json()
}

fn step(app: &TestApp, report: &Value, action: &str, headers: &Headers) -> Value {
    step_status(app, report, action, headers, "", 200)
}

/// `re.fullmatch(r"[A-F0-9]{12}", code)`
fn is_code12(v: &Value) -> bool {
    let code = str_of(v);
    code.len() == 12
        && code
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

struct People {
    admin: Headers,
    eng: Headers,
    rev: Headers,
    lab: Headers,
    labhead: Headers,
}

/// The `world` fixture: two clients with a project each, boreholes with depth data, a CPT and lab
/// tests.
struct World {
    people: People,
    c1: Value,
    c2: Value,
    p1: Value,
    p2: Value,
    authorised: Value,
    pending: Value,
}

fn world(app: &TestApp, admin_headers: &Headers) -> World {
    let people = People {
        admin: admin_headers.clone(),
        eng: h(app, "eng@example.com", "manager"),
        rev: h(app, "rev@example.com", "manager"),
        lab: h(app, "tech@example.com", "lab"),
        labhead: h(app, "labhead@example.com", "lab"),
    };
    let c1 = post(
        app,
        "clients",
        json!({"name": "PT Contoh Pemilik", "type": "private"}),
        admin_headers,
    );
    let c2 = post(
        app,
        "clients",
        json!({"name": "PT Lain Sekali", "type": "private"}),
        admin_headers,
    );
    let p1 = post(
        app,
        "projects",
        json!({"code": "P-1", "name": "Gedung Contoh", "client_id": c1["id"], "status": "ongoing",
               "contract_value": 750000000, "location": "Bekasi"}),
        admin_headers,
    );
    let p2 = post(
        app,
        "projects",
        json!({"code": "P-2", "name": "Gudang Lain", "client_id": c2["id"], "status": "ongoing",
               "contract_value": 990000000}),
        admin_headers,
    );
    for (bid, project) in [("BH-01", &p1), ("BH-02", &p1), ("BX-09", &p2)] {
        let res = app
            .post("/api/reports")
            .json(sample_report(
                json!({"BoreholeID": bid, "ProjectName": project["name"], "FinalDepth_m": "20"}),
            ))
            .headers(admin_headers)
            .send();
        assert_eq!(res.status, 201, "{}", res.text());
    }
    let body = json!({"layers": [{"top": 0, "base": 6, "uscs": "CH", "description": "Lempung lunak"}, {"top": 6, "base": 20, "uscs": "SM"}],
                      "spt": [{"depth": 2, "seat": 1, "inc1": 2, "inc2": 2}, {"depth": 8, "seat": 5, "inc1": 8, "inc2": 9},
                              {"depth": 14, "seat": 9, "inc1": 12, "inc2": 14}],
                      "samples": [{"top": 2, "base": 2.5, "type": "U", "ref": "UDS-1"}], "core": []});
    for bid in ["BH-01", "BH-02", "BX-09"] {
        assert_eq!(
            app.put(&format!("/api/details/{bid}"))
                .json(body.clone())
                .headers(admin_headers)
                .send()
                .status,
            200
        );
    }
    post(
        app,
        "cpt",
        json!({"test_id": "S-01", "project_id": p1["id"], "date": "2026-10-01", "final_depth": 12,
               "readings": [{"depth": 0.2, "qc": 5, "fs": 0.2}, {"depth": 0.4, "qc": 12, "fs": 0.5}]}),
        admin_headers,
    );
    let lab_body = json!({"borehole_id": "BH-01", "sample_ref": "UDS-1", "depth_top": 2, "test_type": "atterberg", "status": "done",
                          "tested": "2026-10-20", "results": {"ll": 62, "pl": 27}, "project_id": p1["id"]});
    let authorised = post(app, "lab_tests", lab_body.clone(), &people.lab);
    let authorised = put(
        app,
        "lab_tests",
        &authorised,
        json!({"authorised": true}),
        &people.labhead,
    );
    let pending = post(
        app,
        "lab_tests",
        merged(
            &lab_body,
            json!({"results": {"ll": 70, "pl": 30}, "depth_top": 2.2}),
        ),
        &people.lab,
    );
    let other = post(
        app,
        "lab_tests",
        merged(
            &lab_body,
            json!({"borehole_id": "BX-09", "project_id": p2["id"]}),
        ),
        &people.lab,
    );
    put(
        app,
        "lab_tests",
        &other,
        json!({"authorised": true}),
        &people.labhead,
    );
    World {
        people,
        c1,
        c2,
        p1,
        p2,
        authorised,
        pending,
    }
}

/// `_issue(client, world, project, **extra)`
fn issue(app: &TestApp, w: &World, project: &Value) -> Value {
    let p = &w.people;
    let report = post(
        app,
        "project_reports",
        json!({"project_id": project["id"], "title": "Laporan penyelidikan tanah",
               "date": "2026-10-25", "template": "building"}),
        &p.eng,
    );
    step(app, &report, "submit", &p.eng);
    step(app, &report, "review", &p.rev);
    step(app, &report, "approve", &p.admin)
}

/// Python's `json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`,
/// written here independently of the server's canonical JSON.
fn sorted_compact(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        sorted_compact(&map[k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(sorted_compact)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn verify(app: &TestApp, token: &str) -> Value {
    app.get(&format!("/api/verify/{token}")).send().json()
}

#[test]
fn test_template_outline_versions_and_seal() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let p = &w.people;
    let t = app
        .get("/api/client-reports/templates")
        .headers(&p.eng)
        .send()
        .json();
    let keys: BTreeSet<String> = pluck(&t["templates"], "key").into_iter().collect();
    for key in [
        "building",
        "bridge",
        "road",
        "port",
        "dam",
        "railway",
        "industrial",
        "slope",
        "general",
    ] {
        assert!(keys.contains(key), "{key}");
    }
    let building = arr(&t["templates"])
        .into_iter()
        .find(|x| x["key"] == "building")
        .expect("building template");
    let titles = pluck(&building["sections"], "title");
    assert_eq!(
        titles[..3],
        [
            "Executive summary",
            "Project and site description",
            "Scope of work and standards"
        ]
    );
    let index = |title: &str| {
        titles
            .iter()
            .position(|t| t == title)
            .unwrap_or_else(|| panic!("{title}"))
    };
    assert!(
        index("Bearing capacity") < index("Settlement")
            && index("Settlement") < index("Liquefaction potential")
            && index("Liquefaction potential") < index("Pile design")
    );
    assert_eq!(titles.last().map(String::as_str), Some("Limitations"));

    let report = post(
        &app,
        "project_reports",
        json!({"project_id": w.p1["id"], "title": "Laporan", "date": "2026-10-25",
               "template": "building", "summary": "Ringkasan lama",
               "references": ["SNI 4153:2008", "SNI 8460:2017"]}),
        &p.eng,
    );
    assert!(
        report["wf_status"] == "draft"
            && report["status"] == "draft"
            && num(&report["version"]) == 1.0
    );
    assert!(
        report["sections"][0]["key"] == "summary"
            && report["sections"][0]["text"] == "Ringkasan lama"
    );
    assert!(str_of(&report["number"]).starts_with("RPT-2026-"));
    // Unknown content sources are refused.
    let bad = json!([merged(
        &report["sections"][0],
        json!({"source": "drop table"})
    )]);
    put_status(
        &app,
        "project_reports",
        &report,
        json!({"sections": bad}),
        &p.eng,
        422,
    );

    let content = app
        .get(&format!(
            "/api/client-reports/{}/content",
            str_of(&report["id"])
        ))
        .headers(&p.eng)
        .send()
        .json();
    let data = &content["content"]["data"];
    assert_eq!(pluck(&data["boreholes"], "id"), ["BH-01", "BH-02"]);
    let scope = &data["scope"];
    assert!(
        num(&scope["boreholes"]) == 2.0
            && num(&scope["metres"]) == 40.0
            && num(&scope["spt"]) == 6.0
    );
    assert!(num(&scope["undisturbed"]) == 2.0 && num(&scope["cpt"]) == 1.0);
    let spt: BTreeSet<String> = arr(&data["parameters"]["spt"])
        .iter()
        .map(|r| {
            format!(
                "{} {} {} {}",
                str_of(&r["uscs"]),
                num(&r["count"]),
                num(&r["min"]),
                num(&r["max"])
            )
        })
        .collect();
    assert_eq!(
        spt,
        BTreeSet::from(["CH 2 4 4".to_string(), "SM 4 17 26".to_string()])
    );
    let authorised: Vec<Value> = arr(&data["lab"])
        .iter()
        .map(|x| x["authorised"].clone())
        .collect();
    assert_eq!(authorised, [json!(true), json!(false)]);
    assert!(pluck(&content["warnings"], "text")
        .iter()
        .any(|t| t.contains("not authorised yet")));
    let refs = &content["content"]["document"]["references"];
    assert_eq!(
        refs[0],
        json!({"code": "SNI 4153:2008", "title": "Standard penetration test (SPT) method"})
    );

    step(&app, &report, "submit", &p.eng);
    step(&app, &report, "review", &p.rev);
    let v1 = step(&app, &report, "approve", &p.admin);
    assert!(
        v1["status"] == "approved"
            && v1["prepared_by"] == "eng@example.com"
            && v1["reviewed_by"] == "rev@example.com"
    );
    assert!(v1["approved_by"] == "admin@example.com" && is_code12(&v1["seal_code"]));
    let seal = seals::lookup(&str_of(&v1["seal_code"]))
        .expect("seal lookup")
        .expect("seal");
    assert!(
        seal["hash"] == v1["seal_hash"]
            && Value::String(seals::digest(&seal["sealed"])) == seal["hash"]
    );
    // The hash is SHA-256 over the canonical JSON of what was issued.
    let independent: String = Sha256::digest(sorted_compact(&seal["sealed"]).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(seal["hash"], independent.as_str());

    // Public check: no sign-in, only the document facts.
    let code = seals::format_code(&str_of(&v1["seal_code"]));
    let public = app.get(&format!("/api/verify/{code}")).send();
    assert_eq!(public.status, 200);
    let view = public.json();
    assert!(
        view["status"] == "valid"
            && view["project"] == "Gedung Contoh"
            && view["number"] == format!("{} v1", str_of(&v1["number"])).as_str()
    );
    assert_eq!(view["document_type"], "Soil investigation report");
    let view_keys: BTreeSet<&str> = view
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        view_keys,
        BTreeSet::from([
            "document_type",
            "number",
            "title",
            "project",
            "issuer",
            "date",
            "status",
            "code",
            "hash",
            "revoked_on",
            "superseded_by"
        ])
    );
    assert!(!view.to_string().contains("BH-01") && view.get("ll").is_none());
    assert_eq!(
        verify(&app, &str_of(&v1["seal_hash"]))["code"],
        code.as_str()
    );
    assert_eq!(app.get("/api/verify/ABCD-EF01-2345").send().status, 404);
    assert_eq!(app.get("/api/verify/not-a-code").send().status, 404);

    // Issued content is frozen; later data changes show as "changed since issue".
    let v1_content = format!("/api/client-reports/{}/content", str_of(&v1["id"]));
    let frozen = app.get(&v1_content).headers(&p.eng).send().json();
    assert!(frozen["changed_since_issue"] == false && frozen["seal"]["intact"] == true);
    app.post("/api/reports")
        .json(sample_report(
            json!({"BoreholeID": "BH-03", "ProjectName": "Gedung Contoh"}),
        ))
        .headers(&p.admin)
        .send();
    let frozen = app.get(&v1_content).headers(&p.eng).send().json();
    assert!(
        frozen["changed_since_issue"] == true
            && arr(&frozen["content"]["data"]["boreholes"]).len() == 2
    );

    // A new version keeps the number, needs a revision note, and supersedes v1 when approved.
    let copy = json!({"project_id": v1["project_id"], "title": v1["title"], "date": "2026-10-28", "template": "building",
                      "sections": v1["sections"], "number": v1["number"], "supersedes_id": v1["id"]});
    post_status(&app, "project_reports", copy.clone(), &p.eng, 422);
    let v2 = post(
        &app,
        "project_reports",
        merged(&copy, json!({"revision_note": "BH-03 ditambahkan"})),
        &p.eng,
    );
    assert!(
        num(&v2["version"]) == 2.0 && v2["number"] == v1["number"] && v2["family_id"] == v1["id"]
    );
    // Only one open version at a time, and numbers stay unique across reports.
    post_status(
        &app,
        "project_reports",
        merged(&copy, json!({"revision_note": "lagi"})),
        &p.eng,
        409,
    );
    post_status(
        &app,
        "project_reports",
        json!({"project_id": v1["project_id"], "title": "Lain", "date": "2026-10-28", "number": v1["number"]}),
        &p.eng,
        409,
    );
    step(&app, &v2, "submit", &p.eng);
    step(&app, &v2, "review", &p.rev);
    let v2 = step(&app, &v2, "approve", &p.admin);
    let old = app
        .get(&format!(
            "/api/records/project_reports/{}",
            str_of(&v1["id"])
        ))
        .headers(&p.eng)
        .send()
        .json();
    assert!(old["status"] == "superseded" && old["superseded_by"] == v2["id"]);
    let view = verify(&app, &code);
    assert!(
        view["status"] == "superseded"
            && view["superseded_by"] == seals::format_code(&str_of(&v2["seal_code"])).as_str()
    );
    // A superseded version cannot be reopened; the current one can, which withdraws its seal.
    step_status(&app, &old, "reopen", &p.admin, "salah", 409);
    step_status(&app, &v2, "reopen", &p.admin, "Koreksi kedalaman", 200);
    let view2 = verify(&app, &str_of(&v2["seal_code"]));
    assert!(view2["status"] == "revoked" && !str_of(&view2["revoked_on"]).is_empty());
}

#[test]
fn test_tampered_seal_is_reported_invalid() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let v1 = issue(&app, &w, &w.p1);
    let name = format!("seal/{}.json", str_of(&v1["seal_hash"]));
    let text = docstore::read_text(&name)
        .expect("read seal")
        .expect("seal document");
    let mut seal: Value = serde_json::from_str(&text).expect("seal JSON");
    seal["sealed"]["content"]["project"]["name"] = json!("Proyek lain");
    docstore::write_text(&name, &seal.to_string(), false).expect("write seal");
    assert_eq!(verify(&app, &str_of(&v1["seal_code"]))["status"], "invalid");
}

#[test]
fn test_lab_result_sealed_when_authorised() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let p = &w.people;
    let t = &w.authorised;
    assert!(is_code12(&t["seal_code"]));
    let code = str_of(&t["seal_code"]);
    let view = verify(&app, &code);
    assert!(view["document_type"] == "Laboratory test result" && view["status"] == "valid");
    assert!(
        view["number"] == "BH-01 / UDS-1"
            && view["title"] == "Atterberg limits"
            && view["project"] == "Gedung Contoh"
    );
    // Saved again unchanged: same seal. Results changed: authorisation and seal withdrawn.
    let same = put(&app, "lab_tests", t, json!({}), &p.lab);
    assert_eq!(same["seal_code"], t["seal_code"]);
    let changed = put(
        &app,
        "lab_tests",
        &same,
        json!({"results": {"ll": 64, "pl": 27}}),
        &p.lab,
    );
    assert!(changed["authorised"] != true);
    assert_eq!(verify(&app, &code)["status"], "revoked");
    let again = put(
        &app,
        "lab_tests",
        &changed,
        json!({"authorised": true}),
        &p.labhead,
    );
    assert_ne!(again["seal_code"], t["seal_code"]);
    assert_eq!(verify(&app, &code)["status"], "superseded");
    assert_eq!(
        verify(&app, &str_of(&again["seal_code"]))["status"],
        "valid"
    );
}

/// A report saved before templates and the flow: legacy fields print as sections.
#[test]
fn test_old_reports_stay_valid() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let p = &w.people;
    let legacy = json!({"id": "a1b2c3d4e5f60718", "number": "RPT-2025-007", "project_id": w.p1["id"], "title": "Lama",
                        "date": "2025-05-01", "status": "approved", "summary": "Ringkas", "recommendations": "Pondasi tiang"});
    let doc = records::doc_name("project_reports", "a1b2c3d4e5f60718").expect("doc name");
    docstore::write_text(&doc, &legacy.to_string(), false).expect("write report");
    let got = app
        .get("/api/records/project_reports/a1b2c3d4e5f60718")
        .headers(&p.eng)
        .send()
        .json();
    assert_eq!(got["number"], "RPT-2025-007");
    let content = app
        .get("/api/client-reports/a1b2c3d4e5f60718/content")
        .headers(&p.eng)
        .send()
        .json()["content"]
        .clone();
    let keys = pluck(&content["document"]["sections"], "key");
    assert!(
        keys.first().map(String::as_str) == Some("summary")
            && keys.last().map(String::as_str) == Some("recommendations")
    );
    let saved = put(&app, "project_reports", &got, json!({}), &p.eng);
    assert!(
        saved["wf_status"] == "draft"
            && num(&saved["version"]) == 1.0
            && saved["status"] == "draft"
    );
}

// --------------------------------------------------------------------------- client role

/// `_client_user(client, admin_headers, world, email="klien@example.com", links=None)`
fn client_user(
    app: &TestApp,
    admin_headers: &Headers,
    w: &World,
    email: &str,
    links: Option<Value>,
) -> Headers {
    let links = links.unwrap_or_else(|| json!([w.c1["id"]]));
    let res = app
        .post("/api/users")
        .json(json!({"email": email, "password": "correct-horse-1", "role": "client", "client_ids": links}))
        .headers(admin_headers)
        .send();
    assert_eq!(res.status, 201, "{}", res.text());
    app.login_headers(email, "correct-horse-1")
}

const PUBLIC: [&str; 9] = [
    "/api/auth/login",
    "/api/auth/setup",
    "/api/auth/signup",
    "/api/auth/reset-with-code",
    "/api/auth/forgot",
    "/api/auth/reset",
    "/api/config",
    "/api/health",
    "/api/verify/{token}",
];

/// The client portal (`/api/client/boreholes/` is the empty-id form of the borehole route).
const CLIENT_OK: [&str; 11] = [
    "/api/auth/me",
    "/api/auth/change-password",
    "/api/auth/2fa/setup",
    "/api/auth/2fa/enable",
    "/api/auth/2fa/disable",
    "/api/auth/recovery-codes",
    "/api/client/overview",
    "/api/client/reports/{report_id}",
    "/api/client/boreholes/{borehole_id}",
    "/api/client/boreholes/",
    "/api/client/projects/{project_id}/lab",
];

/// The account endpoints that `routers/users.rs` dispatches itself from `/api/users/{*rest}`
/// (FastAPI's `{email:path}` routes): not visible as `.route(...)` calls.
const DISPATCHED: [(&str, &str); 6] = [
    ("DELETE", "/api/users/{email}"),
    ("DELETE", "/api/users/{email}/2fa"),
    ("DELETE", "/api/users/requests/{email}"),
    ("POST", "/api/users/requests/{email}/approve"),
    ("PUT", "/api/users/{email}/clients"),
    ("PUT", "/api/users/{email}/password"),
];

/// Every `.route("/api/...", get(..).post(..))` of the server and the [`DISPATCHED`] account
/// endpoints, as (path, methods): the Rust counterpart of `app.openapi()["paths"]`. The test-only
/// routes (`/api/__test__/...`, mounted with `SOILBORING_TESTING=1`) are not part of the API.
fn api_routes() -> Vec<(String, Vec<String>)> {
    let src = repo_root().join("server").join("src");
    let mut files = vec![src.join("app.rs")];
    let mut routers: Vec<_> = std::fs::read_dir(src.join("routers"))
        .expect("routers folder")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    routers.sort();
    files.extend(routers);
    let mut out = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("router source");
        let mut rest = text.as_str();
        while let Some(start) = rest.find(".route(") {
            let after = &rest[start + ".route(".len()..];
            // The argument list: up to the matching parenthesis.
            let mut depth = 1;
            let mut end = after.len();
            for (i, ch) in after.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let args = &after[..end];
            rest = &after[end..];
            let Some(q1) = args.find('"') else { continue };
            let Some(q2) = args[q1 + 1..].find('"') else {
                continue;
            };
            let path = args[q1 + 1..q1 + 1 + q2].replace("{*", "{");
            let handlers = &args[q1 + 2 + q2..];
            // A method with a named handler is an endpoint of this path; a closure only forwards
            // the path to another route's handler (the Python `{email:path}` routes matched in
            // Python's order), which is checked under its own path.
            let mut methods = Vec::new();
            let mut word = String::new();
            for (i, ch) in handlers.char_indices() {
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    word.push(ch);
                    continue;
                }
                let named = handlers[i + 1..]
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
                if ch == '('
                    && named
                    && ["get", "post", "put", "delete", "patch"].contains(&word.as_str())
                {
                    methods.push(word.to_uppercase());
                }
                word.clear();
            }
            if path.starts_with("/api") && !path.starts_with("/api/__test__/") {
                out.push((path, methods));
            }
        }
    }
    for (method, path) in DISPATCHED {
        out.push((path.to_string(), vec![method.to_string()]));
    }
    out
}

/// `re.sub(r"\{[^}]+\}", "a1b2c3d4e5f60718", route_path)`
fn fill_params(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        match rest[open..].find('}') {
            Some(close) => {
                out.push_str("a1b2c3d4e5f60718");
                rest = &rest[open + close + 1..];
            }
            None => {
                rest = &rest[open..];
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Every signed-in endpoint outside the client portal answers 403 to a client account,
/// including endpoints added later (default deny in get_current_user).
#[test]
fn test_client_role_is_denied_everywhere_else() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let ch = client_user(&app, &admin_headers, &w, "klien@example.com", None);
    let mut checked = 0;
    for (route_path, methods) in api_routes() {
        if PUBLIC.contains(&route_path.as_str()) || CLIENT_OK.contains(&route_path.as_str()) {
            continue;
        }
        let path = fill_params(&route_path);
        for method in methods {
            let m = axum::http::Method::from_bytes(method.as_bytes()).expect("method");
            let res = app.request(m, &path).headers(&ch).json(json!({})).send();
            assert_eq!(res.status, 403, "{method} {route_path}: {}", res.status);
            checked += 1;
        }
    }
    assert!(checked > 60, "{checked}");
    // Typical data paths, spelled out.
    let p1_content = format!("/api/client-reports/{}/content", str_of(&w.p1["id"]));
    for path in [
        "/api/records/projects",
        "/api/records/project_reports",
        "/api/records/invoices",
        "/api/reports",
        "/api/depth-overview",
        "/api/details/BH-01",
        "/api/dashboard",
        "/api/summaries?period=weekly",
        "/api/schemas",
        "/api/approvals",
        "/api/samples",
        "/api/users/directory",
        "/api/export/ags?project=x",
        "/api/files/a1b2c3d4e5f60718a1b2c3d4",
        "/api/data-checks",
        p1_content.as_str(),
        "/api/erp/commercial/overview",
        "/api/audit",
    ] {
        assert_eq!(app.get(path).headers(&ch).send().status, 403, "{path}");
    }
    assert_eq!(
        app.post("/api/ai/prompt")
            .json(json!({"question": "x", "max_chars": 1000}))
            .headers(&ch)
            .send()
            .status,
        403
    );
    assert_eq!(
        app.get("/api/auth/me").headers(&ch).send().json()["role"],
        "client"
    );
}

#[test]
fn test_client_sees_only_own_approved_reports_and_logs() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let mine = issue(&app, &w, &w.p1);
    let theirs = issue(&app, &w, &w.p2);
    let draft = post(
        &app,
        "project_reports",
        json!({"project_id": w.p1["id"], "title": "Draf", "date": "2026-10-26"}),
        &w.people.eng,
    );
    let ch = client_user(&app, &admin_headers, &w, "klien@example.com", None);
    let ov = app.get("/api/client/overview").headers(&ch).send();
    assert_eq!(ov.status, 200);
    let ov = ov.json();
    assert_eq!(pluck(&ov["clients"], "name"), ["PT Contoh Pemilik"]);
    assert_eq!(pluck(&ov["projects"], "code"), ["P-1"]);
    let proj = &ov["projects"][0];
    assert_eq!(pluck(&proj["reports"], "id"), [str_of(&mine["id"])]);
    assert!(
        pluck(&proj["boreholes"], "id") == ["BH-01", "BH-02"] && num(&proj["lab_results"]) == 1.0
    );
    let text = ov.to_string();
    for secret in [
        "contract_value",
        "750000000",
        "Gudang Lain",
        "BX-09",
        "price",
        "invoice",
        "eng@example.com",
    ] {
        assert!(!text.contains(secret), "{secret}");
    }

    let rep = app
        .get(&format!("/api/client/reports/{}", str_of(&mine["id"])))
        .headers(&ch)
        .send();
    assert!(rep.status == 200 && rep.json()["seal"]["status"] == "valid");
    assert!(!rep.text().contains("contract_value"));
    for (id, status) in [
        (str_of(&theirs["id"]), 404),
        (str_of(&draft["id"]), 404),
        ("zz".to_string(), 404),
    ] {
        assert_eq!(
            app.get(&format!("/api/client/reports/{id}"))
                .headers(&ch)
                .send()
                .status,
            status,
            "{id}"
        );
    }

    let log = app.get("/api/client/boreholes/BH-01").headers(&ch).send();
    assert!(log.status == 200 && log.json()["details"]["layers"][0]["uscs"] == "CH");
    assert!(
        log.json()["report"].get("SubmittedBy").is_none()
            && log.json()["details"]["photos"] == json!([])
    );
    assert_eq!(
        app.get("/api/client/boreholes/BX-09")
            .headers(&ch)
            .send()
            .status,
        404
    );
    assert_eq!(
        app.get("/api/client/boreholes/NOPE")
            .headers(&ch)
            .send()
            .status,
        404
    );

    let lab = app
        .get(&format!("/api/client/projects/{}/lab", str_of(&w.p1["id"])))
        .headers(&ch)
        .send()
        .json();
    assert_eq!(pluck(&lab, "id"), [str_of(&w.authorised["id"])]); // the unauthorised result is not shown
    assert_eq!(
        app.get(&format!("/api/client/projects/{}/lab", str_of(&w.p2["id"])))
            .headers(&ch)
            .send()
            .status,
        404
    );

    // Staff cannot use the portal endpoints; a client with no links sees nothing.
    assert_eq!(
        app.get("/api/client/overview")
            .headers(&admin_headers)
            .send()
            .status,
        403
    );
    let nobody = client_user(
        &app,
        &admin_headers,
        &w,
        "kosong@example.com",
        Some(json!([])),
    );
    assert_eq!(
        app.get("/api/client/overview")
            .headers(&nobody)
            .send()
            .json()["projects"],
        json!([])
    );
    assert_eq!(
        app.get(&format!("/api/client/reports/{}", str_of(&mine["id"])))
            .headers(&nobody)
            .send()
            .status,
        404
    );
}

#[test]
fn test_client_accounts_admin() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let ch = client_user(
        &app,
        &admin_headers,
        &w,
        "klien@example.com",
        Some(json!([])),
    );
    let users = app.get("/api/users").headers(&admin_headers).send().json();
    let klien = arr(&users)
        .into_iter()
        .find(|u| u["email"] == "klien@example.com")
        .expect("client account");
    assert!(klien["role"] == "client" && klien["client_ids"] == json!([]));
    let res = app
        .put("/api/users/klien@example.com/clients")
        .json(json!({"client_ids": [w.c2["id"]]}))
        .headers(&admin_headers)
        .send();
    assert!(res.status == 200 && res.json()["client_ids"] == json!([w.c2["id"]]));
    assert_eq!(
        pluck(
            &app.get("/api/client/overview").headers(&ch).send().json()["projects"],
            "code"
        ),
        ["P-2"]
    );
    assert_eq!(
        app.put("/api/users/klien@example.com/clients")
            .json(json!({"client_ids": ["0000000000000000"]}))
            .headers(&admin_headers)
            .send()
            .status,
        422
    );
    assert_eq!(
        app.put("/api/users/eng@example.com/clients")
            .json(json!({"client_ids": []}))
            .headers(&admin_headers)
            .send()
            .status,
        400
    );
    assert_eq!(
        app.put("/api/users/klien@example.com/clients")
            .json(json!({"client_ids": []}))
            .headers(&w.people.eng)
            .send()
            .status,
        403
    );
    // Client accounts are not offered as staff (engineer, reviewer ...).
    let directory = app
        .get("/api/users/directory")
        .headers(&admin_headers)
        .send()
        .json();
    assert!(!pluck(&directory, "email").contains(&"klien@example.com".to_string()));
    // An account request can be approved as a client account.
    assert_eq!(
        app.post("/api/auth/signup")
            .json(
                json!({"email": "owner@example.com", "name": "Pemilik", "department": "other",
                         "password": "correct-horse-1"})
            )
            .send()
            .status,
        202
    );
    let ok = app
        .post("/api/users/requests/owner@example.com/approve")
        .json(json!({"role": "client", "client_ids": [w.c1["id"]]}))
        .headers(&admin_headers)
        .send();
    assert_eq!(ok.status, 201, "{}", ok.text());
    let oh = app.login_headers("owner@example.com", "correct-horse-1");
    assert_eq!(
        pluck(
            &app.get("/api/client/overview").headers(&oh).send().json()["projects"],
            "code"
        ),
        ["P-1"]
    );
}

// --------------------------------------------------------------------------- data checks and dashboard

/// `[(i["text"], i["vars"]) for i in c["items"]]`
fn items_of(check: &Value) -> Vec<(String, Value)> {
    arr(&check["items"])
        .iter()
        .map(|i| (str_of(&i["text"]), i["vars"].clone()))
        .collect()
}

fn has(items: &[(String, Value)], text: &str, vars: Value) -> bool {
    items.iter().any(|(t, v)| t == text && py_eq(v, &vars))
}

#[test]
fn test_data_checks() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let w = world(&app, &admin_headers);
    let p = &w.people;
    app.post("/api/reports")
        .json(sample_report(
            json!({"BoreholeID": "BH 1", "ProjectName": "Gedung Contoh", "Latitude": "",
                                   "Longitude": "", "FinalDepth_m": "10"}),
        ))
        .headers(&admin_headers)
        .send();
    let body = json!({"layers": [{"top": 0.5, "base": 3, "uscs": "CL"}, {"top": 4, "base": 12, "uscs": "SM"}],
                      "spt": [{"depth": 5, "seat": 10, "inc1": 3, "inc2": 4}, {"depth": 6.5, "seat": 20, "inc1": 30, "inc2": 40},
                              {"depth": 8, "seat": 40, "inc1": 60, "inc2": 55}],
                      "samples": [], "core": []});
    assert_eq!(
        app.put("/api/details/BH 1")
            .json(body)
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    post(
        &app,
        "lab_tests",
        json!({"borehole_id": "BH-77", "sample_ref": "UDS-9", "depth_top": 1, "test_type": "atterberg",
               "status": "received"}),
        &p.lab,
    );
    post(
        &app,
        "cpt",
        json!({"test_id": "S-EMPTY", "date": "2026-10-01"}),
        &admin_headers,
    );
    assert_eq!(
        app.get("/api/data-checks").headers(&p.lab).send().status,
        403
    );
    let res = app.get("/api/data-checks?days=-1").headers(&p.eng).send();
    assert_eq!(res.status, 422);
    let checks = app
        .get("/api/data-checks?days=0")
        .headers(&p.eng)
        .send()
        .json()["checks"]
        .clone();
    let out = |key: &str| {
        arr(&checks)
            .into_iter()
            .find(|c| c["key"] == key)
            .unwrap_or_else(|| panic!("no check {key}"))
    };
    let texts = |key: &str| items_of(&out(key));
    assert!(has(
        &texts("duplicate_ids"),
        "{ids} may be the same borehole",
        json!({"ids": "BH 1, BH-01"})
    ));
    let strata: Vec<String> = texts("strata")
        .into_iter()
        .filter(|(_, v)| v["id"] == "BH 1")
        .map(|(t, _)| t)
        .collect();
    assert_eq!(
        strata,
        [
            "{id}: no stratum from 0 to {top} m",
            "{id}: gap between {a} m and {b} m"
        ]
    );
    assert!(has(
        &texts("too_deep"),
        "{id}: {what} reach {depth} m, the final depth is {final} m",
        json!({"id": "BH 1", "what": "Strata", "depth": "12", "final": "10"})
    ));
    let spt: Vec<(String, Value)> = texts("spt")
        .into_iter()
        .filter(|(_, v)| v["id"] == "BH 1")
        .collect();
    assert!(has(
        &spt,
        "{id} at {depth} m: N = {n} without a recorded refusal",
        json!({"id": "BH 1", "depth": "8", "n": 115})
    ));
    assert!(spt.iter().any(|(t, v)| t.starts_with("{id}: N jumps")
        && py_eq(&v["a"], &json!(7))
        && py_eq(&v["b"], &json!(70))));
    assert!(has(
        &texts("location"),
        "{id}: no coordinates",
        json!({"id": "BH 1"})
    ));
    assert!(has(
        &texts("location"),
        "{id}: no ground elevation",
        json!({"id": "BH-01"})
    ));
    assert!(texts("orphans").iter().any(|(_, v)| v["id"] == "BH-77"));
    // The pending test of the fixture is done and not authorised (0 days allowed).
    let unauthorised = out("unauthorised");
    let targets: Vec<Value> = arr(&unauthorised["items"])
        .iter()
        .map(|i| i["target"]["id"].clone())
        .collect();
    assert_eq!(targets, [w.pending["id"].clone()]);
    let labels: Vec<Value> = arr(&out("cpt_readings")["items"])
        .iter()
        .map(|i| i["target"]["label"].clone())
        .collect();
    assert_eq!(labels, [json!("S-EMPTY")]);
    assert_eq!(unauthorised["items"][0]["target"]["kind"], "lab_test");
}

#[test]
fn test_dashboard_distributions() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let _w = world(&app, &admin_headers);
    app.post("/api/reports")
        .json(sample_report(
            json!({"BoreholeID": "BH-50", "FinalDepth_m": "55",
                                   "GroundwaterEncountered": false, "GroundwaterDepth_m": ""}),
        ))
        .headers(&admin_headers)
        .send();
    let d = app
        .get("/api/dashboard")
        .headers(&admin_headers)
        .send()
        .json();
    assert_py_eq!(
        d["depth_breakdown"],
        json!([
            ["0–10 m", 0],
            ["10–20 m", 0],
            ["20–30 m", 3],
            ["30–50 m", 0],
            ["≥ 50 m", 1]
        ])
    );
    assert_py_eq!(
        d["groundwater_breakdown"],
        json!({"encountered": 3, "not_encountered": 1, "not_recorded": 0})
    );
    assert_eq!(num(&d["groundwater_rate_pct"]), 75.0);
    assert_py_eq!(d["strata_uscs_m"], json!({"SM": 42.0, "CH": 18.0}));
    let truthy = |v: &Value| match v {
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
        Value::Null => false,
        _ => true,
    };
    assert!(truthy(&d["method_breakdown"]) && truthy(&d["uscs_breakdown"]));
}
