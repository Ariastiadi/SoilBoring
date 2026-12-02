//! Port of `backend/tests/test_ags.py`: the AGS4 export.
//!
//! The Python tests also run the official AGS4 checker (the `python_ags4` package) on the
//! export. That checker is Python only, so here every export is read back with the server's
//! own AGS4 reader (`ags_import::parse`, which applies the AGS4 file rules) and must give no
//! errors; the tables are then checked like the pytest file checks its dataframes. That the
//! files pass the official checker is covered by `server/tests/ags_diff.rs`: the Rust export of
//! the same inputs (these test cases included) is byte-identical to the Python export, which
//! passes the official checker in the Python suite.

use serde_json::{json, Map, Value};
use soilboring_server::{ags, ags_import, details, docstore, storage};

use crate::common::*;

fn record(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("a JSON object")
}

/// `_check(tmp_path, text)` with the server's own AGS4 reader: the read tables, no errors.
fn check(text: &str) -> ags_import::Parsed {
    let parsed = ags_import::parse(text).unwrap_or_else(|e| panic!("not readable: {}", e.0));
    assert_eq!(parsed.errors, Vec::<Value>::new(), "{text}");
    parsed
}

/// The DATA rows of one group.
fn data<'a>(parsed: &'a ags_import::Parsed, group: &str) -> &'a [ags_import::Row] {
    &parsed
        .groups
        .get(group)
        .unwrap_or_else(|| panic!("no {group} group"))
        .rows
}

/// One column of a group's DATA rows.
fn column(parsed: &ags_import::Parsed, group: &str, heading: &str) -> Vec<String> {
    data(parsed, group)
        .iter()
        .map(|r| r.get(heading).cloned().unwrap_or_default())
        .collect()
}

/// The first DATA row of `group` for one LOCA_ID (`df.set_index("LOCA_ID").loc[id]`).
fn row_of<'a>(parsed: &'a ags_import::Parsed, group: &str, id: &str) -> &'a ags_import::Row {
    data(parsed, group)
        .iter()
        .find(|r| r.get("LOCA_ID").map(String::as_str) == Some(id))
        .unwrap_or_else(|| panic!("no {group} row for {id}"))
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn rows() -> Vec<Map<String, Value>> {
    [
        sample_report(json!({"BoreholeID": "BH-01", "ProjectName": "Jembatan Kali", "Latitude": "-6.175123",
            "Longitude": "106.865201", "GroundElevation_mRL": "8.5", "BoreholeDiameter_mm": "150",
            "CasingInstalled_mm": "100", "GroundwaterEncountered": "True", "GroundwaterDepth_m": "3.2",
            "SoilDescription": "Lempung \"lanau\", abu-abu", "USCS_Class": "CH", "Avg_SPT_N60": "27.5",
            "DrillingMethod": "Wash Boring + SPT", "LoggingGeologist": "Ahli Géoteknik"})),
        sample_report(json!({"BoreholeID": "BH-02", "ProjectName": "Jembatan Kali", "DrillingMethod": "Sonic + vane",
            "Latitude": "", "Longitude": "", "GroundwaterEncountered": "False", "FinalDepth_m": "12"})),
        sample_report(json!({"BoreholeID": "BH-03", "ProjectName": "Jembatan Kali",
            "DrillingMethod": "Hollow Stem Auger", "EndDate": ""})),
        sample_report(json!({"BoreholeID": "OTHER-1", "ProjectName": "Another project"})),
    ]
    .into_iter()
    .map(record)
    .collect()
}

fn build(
    project: &str,
    rows: &[Map<String, Value>],
    depth: Option<&Map<String, Value>>,
) -> (String, String) {
    ags::build_ags(project, rows, None, depth).unwrap_or_else(|e| panic!("{}", e.0))
}

#[test]
fn test_export_passes_official_checker() {
    let (name, text) = build("jembatan kali", &rows(), None);
    assert_eq!(name, "JEMBATAN-KALI.ags");
    let tables = check(&text);
    assert_eq!(
        sorted(column(&tables, "LOCA", "LOCA_ID")),
        ["BH-01", "BH-02", "BH-03"]
    ); // other projects excluded
    let bh1 = row_of(&tables, "LOCA", "BH-01");
    assert_eq!(bh1["LOCA_TYPE"], "W");
    assert_eq!(bh1["LOCA_FDEP"], "30.00");
    assert!(bh1["LOCA_LAT"].starts_with("-06:10:30"));
    assert!(
        bh1["LOCA_REM"].contains("USCS: CH") && bh1["LOCA_REM"].contains("Average SPT N60: 27.5")
    );
    let abbr = column(&tables, "ABBR", "ABBR_CODE");
    for code in ["W", "AUGH", "M1"] {
        assert!(abbr.iter().any(|c| c == code), "{code} not in {abbr:?}");
    }
    // BH-02 has no groundwater; BH-01 and BH-03 (sample default) do.
    assert_eq!(
        sorted(column(&tables, "WSTG", "LOCA_ID")),
        ["BH-01", "BH-03"]
    );
    assert!(column(&tables, "WSTG", "WSTG_DPTH").contains(&"3.20".to_string()));
    assert!(text.contains("\r\n") && text.is_ascii());
}

#[test]
fn test_minimal_log_still_valid() {
    let rows = vec![record(sample_report(
        json!({"BoreholeID": "X1", "Latitude": "", "Longitude": "",
        "BoreholeDiameter_mm": "", "CasingInstalled_mm": "", "GroundwaterEncountered": "False"}),
    ))];
    let project = str_of(&rows[0]["ProjectName"]);
    let (_, text) = build(&project, &rows, None);
    check(&text);
}

#[test]
fn test_ids_that_collide_after_ascii_conversion_are_refused() {
    let rows = vec![
        record(sample_report(json!({"BoreholeID": "BH-é1"}))),
        record(sample_report(json!({"BoreholeID": "BH-e1"}))),
    ];
    let project = str_of(&rows[0]["ProjectName"]);
    assert!(ags::build_ags(&project, &rows, None, None).is_err());
}

#[test]
fn test_export_endpoint() {
    let app = TestApp::new();
    let general_headers = app.general_headers();
    storage::write_reports(&rows()).unwrap();
    let res = app
        .get("/api/export/ags")
        .query(&[("project", "Jembatan Kali")])
        .headers(&general_headers)
        .send();
    assert_eq!(res.status, 200);
    assert_eq!(
        res.h("content-disposition"),
        "attachment; filename=\"JEMBATAN-KALI.ags\""
    );
    assert!(res.text().starts_with("\"GROUP\",\"PROJ\""));
    assert_eq!(
        app.get("/api/export/ags")
            .query(&[("project", "Nope")])
            .headers(&general_headers)
            .send()
            .status,
        404
    );
    assert_eq!(
        app.get("/api/export/ags")
            .query(&[("project", "Jembatan Kali")])
            .send()
            .status,
        401
    );
}

#[test]
fn test_cpt_and_hand_auger_use_standard_codes() {
    let rows = vec![
        record(sample_report(
            json!({"BoreholeID": "S-01", "DrillingMethod": "CPT / CPTu (Sondir)"}),
        )),
        record(sample_report(
            json!({"BoreholeID": "HA-01", "DrillingMethod": "Hand Auger"}),
        )),
    ];
    let project = str_of(&rows[0]["ProjectName"]);
    let (_, text) = build(&project, &rows, None);
    check(&text);
    assert!(
        text.contains("\"DATA\",\"S-01\",\"SCP\"") && text.contains("\"DATA\",\"HA-01\",\"HA\"")
    );
    assert!(text.contains("\"LOCA_TYPE\",\"SCP\",\"Static cone penetrometer\",\"AGS4\""));
}

#[test]
fn test_rig_and_core_size() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let rows = vec![
        record(sample_report(
            json!({"BoreholeID": "C-01", "DrillingMethod": "Coring + SPT",
            "DrillRig": "LF90D rig 2", "CoreSize": "HQ", "BoreholeDiameter_mm": ""}),
        )),
        record(sample_report(
            json!({"BoreholeID": "C-02", "DrillingMethod": "Coring + SPT",
            "CoreSize": "NQ", "BoreholeDiameter_mm": "80"}),
        )),
    ];
    let project = str_of(&rows[0]["ProjectName"]);
    let (_, text) = build(&project, &rows, None);
    let tables = check(&text);
    let hdph = row_of(&tables, "HDPH", "C-01");
    assert_eq!(hdph["HDPH_EXC"], "LF90D rig 2");
    assert_eq!(hdph["HDPH_BTYP"], "HQ wireline");
    assert_eq!(row_of(&tables, "HDIA", "C-01")["HDIA_DIAM"], "96"); // nominal HQ hole when no diameter was logged
    assert_eq!(row_of(&tables, "HDIA", "C-02")["HDIA_DIAM"], "80"); // a logged diameter wins
                                                                    // The API accepts the new fields and rejects unknown core sizes.
    let ok = app
        .post("/api/reports")
        .json(sample_report(
            json!({"BoreholeID": "C-03", "CoreSize": "pq", "DrillRig": "Rig 1"}),
        ))
        .headers(&admin_headers)
        .send();
    assert_eq!(ok.status, 201);
    assert_eq!(
        storage::get_report("C-03").unwrap().unwrap()["CoreSize"],
        "PQ"
    );
    let bad = app
        .post("/api/reports")
        .json(sample_report(
            json!({"BoreholeID": "C-04", "CoreSize": "ZQ"}),
        ))
        .headers(&admin_headers)
        .send();
    assert_eq!(bad.status, 422);
}

/// Python's `str(value)` of a sample report value.
fn py_str(v: &Value) -> String {
    match v {
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => str_of(other),
    }
}

#[test]
fn test_old_csv_without_new_columns_still_loads() {
    let app = TestApp::new();
    let admin_headers = app.admin_headers();
    let old_headers: Vec<&str> = storage::HEADERS
        .iter()
        .copied()
        .filter(|h| *h != "DrillRig" && *h != "CoreSize")
        .collect();
    let row = sample_report(json!({}));
    let values: Vec<String> = old_headers
        .iter()
        .map(|h| row.get(*h).map(py_str).unwrap_or_default())
        .collect();
    docstore::write_text(
        storage::DOC,
        &format!("{}\n{}\n", old_headers.join(","), values.join(",")),
        false,
    )
    .unwrap();
    assert_eq!(
        app.get("/api/reports")
            .headers(&admin_headers)
            .send()
            .json()[0]["DrillRig"],
        ""
    );
    assert_eq!(
        app.put("/api/reports/BH-001")
            .json(json!({"DrillRig": "Rig 7"}))
            .headers(&admin_headers)
            .send()
            .status,
        200
    );
    let stored = docstore::read_text(storage::DOC).unwrap().unwrap();
    assert_eq!(stored.lines().next().unwrap(), storage::HEADERS.join(","));
}

/// `_depth()`: the depth data of BH-01 as `DetailsIn.model_validate(...).model_dump()`.
fn depth() -> Map<String, Value> {
    let data = details::details_in(
        json!({
            "layers": [
                {"top": 0, "base": 3.5, "uscs": "CH", "description": "Lempung lunak abu-abu"},
                {"top": 3.5, "base": 12, "uscs": "SM", "description": ""},
                {"top": 12, "base": 30, "uscs": "XX", "description": "Batuan lapuk"},
            ],
            "spt": [
                {"depth": 2, "seat": 1, "inc1": 2, "inc2": 2},
                {"depth": 27, "seat": 20, "inc1": 50, "penetration_mm": 80, "remarks": "refusal"},
            ],
            "samples": [{"top": 1.5, "base": 2, "type": "U", "ref": "UDS-1"}, {"top": 6, "type": "D"}],
            "core": [{"top": 25, "base": 28, "tcr": 95, "scr": 80, "rqd": 60}],
        })
        .as_object()
        .unwrap(),
    )
    .expect("valid depth data");
    record(json!({"BH-01": Value::Object(data.dump())}))
}

#[test]
fn test_depth_groups_pass_official_checker() {
    let mut rows = rows();
    for r in rows.iter_mut() {
        if r["BoreholeID"] == "BH-01" {
            r.insert("CoreSize".into(), json!("NQ"));
        }
    }
    let (_, text) = build("jembatan kali", &rows, Some(&depth()));
    let tables = check(&text);
    assert_eq!(column(&tables, "GEOL", "GEOL_LEG"), ["201", "403", ""]);
    assert_eq!(column(&tables, "GEOL", "GEOL_DESC")[1], "Silty SAND"); // empty description falls back to the legend name
    assert_eq!(column(&tables, "ISPT", "ISPT_NVAL"), ["4", "50"]);
    assert_eq!(column(&tables, "ISPT", "ISPT_REP"), ["N=4", "50/80mm"]);
    assert_eq!(column(&tables, "ISPT", "ISPT_NPEN"), ["450", "230"]);
    assert_eq!(column(&tables, "SAMP", "SAMP_REF"), ["UDS-1", "D1"]);
    let ids = column(&tables, "SAMP", "SAMP_ID");
    assert!(ids.len() == 2 && ids[0] != ids[1]);
    let core = &data(&tables, "CORE")[0];
    assert!(core["CORE_RQD"] == "60" && core["CORE_DIAM"] == "48");
    let abbr = column(&tables, "ABBR", "ABBR_CODE");
    for code in ["201", "403", "S", "U", "D"] {
        assert!(abbr.iter().any(|c| c == code), "{code} not in {abbr:?}");
    }
}

#[test]
fn test_generated_sample_refs_never_collide_with_typed_ones() {
    let depth = record(json!({"BH-01": {"samples": [
        {"top": 1, "type": "D", "ref": ""}, {"top": 1, "type": "D", "ref": "D1"}]}}));
    let (_, text) = build("jembatan kali", &rows(), Some(&depth));
    check(&text);
}
