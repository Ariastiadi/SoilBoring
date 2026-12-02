//! Port of `backend/tests/test_workflow.py`: approval flow (drafter → reviewer → approver),
//! separation of duties, locks and the inbox.

use serde_json::json;

use crate::common::*;

fn user(app: &TestApp, email: &str, role: &str) -> Headers {
    let (email, password) = app.make_user(email, DEFAULT_PASSWORD, role);
    app.login_headers(&email, &password)
}

#[test]
fn test_contract_approval_flow() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let mgr = user(&app, "pm@example.com", "manager");
    let mgr2 = user(&app, "pm2@example.com", "manager");
    let c = app
        .post("/api/records/clients")
        .json(json!({"name": "Klien WF", "type": "private"}))
        .headers(&admin_headers)
        .send()
        .json();
    let p = app
        .post("/api/records/projects")
        .json(json!({"code": "WF-1", "name": "WF", "client_id": c["id"], "status": "contract"}))
        .headers(&admin_headers)
        .send()
        .json();
    let k = app
        .post("/api/records/contracts")
        .json(json!({"number": "K-WF-1", "project_id": p["id"], "date": "2026-10-01", "value": 1000000, "status": "draft"}))
        .headers(&mgr)
        .send();
    assert_eq!(k.status, 201, "{}", k.text());
    let k = k.json();
    assert_eq!(k["wf_status"], "draft");
    let id = str_of(&k["id"]);
    let url = format!("/api/records/contracts/{id}/workflow");
    let act = |action: serde_json::Value, headers: &Headers| {
        app.post(&url).json(action).headers(headers).send()
    };
    assert_eq!(act(json!({"action": "review"}), &mgr).status, 409); // not submitted yet
    assert_eq!(
        act(json!({"action": "submit"}), &mgr).json()["wf_status"],
        "submitted"
    );
    // The drafter cannot review their own submission; another manager can, after which it is
    // locked for managers.
    assert_eq!(act(json!({"action": "review"}), &mgr).status, 409);
    assert_eq!(act(json!({"action": "return"}), &mgr2).status, 409); // a return needs a note
    assert_eq!(
        act(json!({"action": "review"}), &mgr2).json()["wf_status"],
        "reviewed"
    );
    let put = app
        .put(&format!("/api/records/contracts/{id}"))
        .json(json!({"number": "K-WF-1", "project_id": p["id"], "date": "2026-10-01", "value": 2, "status": "draft"}))
        .headers(&mgr2)
        .send();
    assert_eq!(put.status, 409);
    let inbox = app
        .get("/api/approvals")
        .headers(&admin_headers)
        .send()
        .json();
    assert!(inbox
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["id"] == k["id"] && i["state"] == "reviewed"));
    assert_eq!(
        act(
            json!({"action": "return", "note": "Nilai kontrak dicek ulang"}),
            &admin_headers
        )
        .json()["wf_status"],
        "submitted"
    );
    assert_eq!(
        act(json!({"action": "review"}), &mgr2).json()["wf_status"],
        "reviewed"
    );
    let done = act(json!({"action": "approve"}), &admin_headers).json();
    assert!(
        done["wf_status"] == "approved"
            && pluck(&done["wf_history"], "action")
                == ["submit", "review", "return", "review", "approve"]
    );
    assert_eq!(
        app.delete(&format!("/api/records/contracts/{id}"))
            .headers(&admin_headers)
            .send()
            .status,
        409
    );
    assert_eq!(
        act(
            json!({"action": "reopen", "note": "Adendum"}),
            &admin_headers
        )
        .json()["wf_status"],
        "draft"
    );
    // Readonly approval fields cannot be set by a save.
    let put = app
        .put(&format!("/api/records/contracts/{id}"))
        .json(json!({"number": "K-WF-1", "project_id": p["id"], "date": "2026-10-01", "value": 5, "status": "draft",
                     "wf_status": "approved"}))
        .headers(&admin_headers)
        .send()
        .json();
    assert_eq!(put["wf_status"], "draft");
}
