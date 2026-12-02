//! Ports of the direct-call tests of `test_ai_and_analytics.py`.

use std::cell::Cell;

use super::tests_support::sample_report;
use super::*;

fn rows() -> Vec<Record> {
    vec![
        sample_report(
            json!({"BoreholeID": "BH-1", "Remarks": "soft clay, high moisture",
                             "SoilDescription": "Lempung lunak"}),
        ),
        sample_report(
            json!({"BoreholeID": "BH-2", "SiteName": "Zona B", "StartDate": "2026-03-12",
                             "EndDate": "2026-03-12", "USCS_Class": "SM", "SoilDescription": "Pasir lanau"}),
        ),
    ]
}

/// A small CSV reader (quoted fields, doubled quotes, newlines inside quotes).
fn read_csv(text: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            quoted = true;
        } else if c == ',' {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            out.push(std::mem::take(&mut row));
        } else {
            field.push(c);
        }
    }
    row.push(field);
    out.push(row);
    out
}

#[test]
fn ai_context_is_clean_csv_with_header_first() {
    let block = build_ai_context("clay at zona a", &rows(), 30, None, None);
    let parsed = read_csv(&block);
    assert_eq!(parsed[0][0], "BoreholeID");
    let mut ids: Vec<&str> = parsed[1..].iter().map(|r| r[0].as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["BH-1", "BH-2"]);
    let remarks = parsed[0].iter().position(|c| c == "Remarks").unwrap();
    assert!(parsed[1..]
        .iter()
        .any(|r| r[remarks] == "soft clay, high moisture"));
    assert!(parsed.iter().all(|r| r.len() == parsed[0].len()));
    assert!(block.contains("\"soft clay, high moisture\""));
}

#[test]
fn ai_context_ranks_matching_rows_first() {
    let block = build_ai_context("pasir lanau", &rows(), 1, None, None);
    assert!(block.contains("BH-2") && !block.contains("BH-1"));
}

#[test]
fn ai_context_keeps_zero_values() {
    let data = vec![sample_report(
        json!({"BoreholeID": "BH-0", "GroundwaterDepth_m": "0", "FinalDepth_m": "0"}),
    )];
    let block = build_ai_context("x", &data, 30, None, None);
    let parsed = read_csv(&block);
    let col = parsed[0]
        .iter()
        .position(|c| c == "GroundwaterDepth_m")
        .unwrap();
    assert_eq!(parsed[1][col], "0.0");
}

#[test]
fn ai_context_with_depth_data() {
    let data = vec![sample_report(json!({"BoreholeID": "BH-D"}))];
    let depth = json!({"BH-D": {
        "layers": [{"top": 0.0, "base": 6.0, "uscs": "CH", "description": "lempung"},
                   {"top": 6.0, "base": 20.5, "uscs": "", "description": ""}],
        "spt": [{"depth": 1.5, "seat": 1, "inc1": 2, "inc2": 3, "n": 5},
                {"depth": 18.0, "seat": 20, "inc1": 50, "inc2": null, "penetration_mm": 80}],
    }});
    let block = build_ai_context("x", &data, 30, None, depth.as_object());
    let parsed = read_csv(&block);
    assert_eq!(parsed[1][12], "0-6 CH lempung; 6-20.5");
    assert_eq!(parsed[1][13], "1.5:5; 18:50/80mm");
}

#[test]
fn narrative_is_cached_and_failures_are_not() {
    let calls = Cell::new(0);
    let fail = Cell::new(true);
    let ask = |_: &str, _: &str| {
        calls.set(calls.get() + 1);
        if fail.get() {
            Err(AiUnavailable("down".into()))
        } else {
            Ok("All good.".to_string())
        }
    };
    // A payload no other test uses, so the shared cache cannot interfere.
    let payload = json!({"total_boreholes": 2, "unique": "narrative_is_cached"});
    let run = || {
        narrative_with(
            "Soil boring operations dashboard",
            DASHBOARD_INSTRUCTION,
            &payload,
            true,
            &ask,
        )
    };
    assert_eq!(run()["narrative"], Value::Null);
    assert_eq!(run()["narrative"], Value::Null);
    assert_eq!(calls.get(), 2); // failures are retried, never cached
    fail.set(false);
    assert_eq!(run()["narrative"], json!("All good."));
    assert_eq!(run()["narrative"], json!("All good."));
    assert_eq!(calls.get(), 3); // second success served from cache
    assert_eq!(run()["narrative_prompt"], Value::Null);
}

#[test]
fn no_ai_without_server() {
    let ask = |_: &str, _: &str| -> Result<String, AiUnavailable> { panic!("not called") };
    let out = narrative_with("T", "I", &json!({"a": 1}), false, &ask);
    assert_eq!(out["narrative"], Value::Null);
    assert_eq!(out["narrative_prompt"]["instruction"], "I");
}

#[test]
fn non_finite_numbers_are_ignored() {
    assert_eq!(parse_float(Some(&json!("nan"))), None);
    assert_eq!(parse_float(Some(&json!("inf"))), None);
    assert_eq!(parse_float(Some(&json!("3.5"))), Some(3.5));
    assert_eq!(parse_float(Some(&json!("None"))), None);
    assert_eq!(parse_float(Some(&json!(" 2 "))), Some(2.0));
}

#[test]
fn summary_timestamp_uses_app_timezone() {
    let report = build_summary_report(
        &[sample_report(json!({}))],
        "monthly",
        &SummaryOptions {
            month: Some(3),
            year: Some(2026),
            lang: "en".into(),
            ..SummaryOptions::default()
        },
    );
    let as_of = report["stats"]["as_of"].as_str().unwrap();
    assert!(as_of.ends_with(&config::timezone_label()));
    assert_eq!(config::timezone_label(), "Asia/Jakarta");
}

#[test]
fn ai_context_respects_max_chars() {
    let data: Vec<Record> = (0..20)
        .map(|i| {
            let day = format!("2026-03-{:02}", i + 1);
            sample_report(
                json!({"BoreholeID": format!("BH-{i:02}"), "StartDate": day, "EndDate": day}),
            )
        })
        .collect();
    let full = build_ai_context("x", &data, 30, None, None);
    let limit = py::len(&full) / 3;
    let small = build_ai_context("x", &data, 30, Some(limit), None);
    assert!(py::len(&small) <= limit);
    let parsed = read_csv(&small);
    assert!(parsed[0][0] == "BoreholeID" && (1..20).contains(&(parsed.len() - 1)));
    assert!(parsed.iter().all(|r| r.len() == parsed[0].len())); // rows are never cut in half
}

#[test]
fn without_server_ai_the_browser_gets_the_narrative_prompt() {
    // No OLLAMA_URL in the unit test environment.
    if ollama_client::ai_server_configured() {
        return;
    }
    let report = build_dashboard_report(&rows(), "en");
    assert_eq!(report["narrative"], Value::Null);
    let prompt = &report["narrative_prompt"];
    assert!(prompt["instruction"]
        .as_str()
        .unwrap()
        .contains("executive briefing"));
    let context = prompt["context"].as_str().unwrap();
    assert!(context.contains("BH-") || context.contains("total_boreholes"));
    let summary = build_summary_report(
        &rows(),
        "monthly",
        &SummaryOptions {
            month: Some(3),
            year: Some(2026),
            lang: "en".into(),
            ..SummaryOptions::default()
        },
    );
    assert!(summary["narrative"].is_null());
    assert!(py::truthy(&summary["narrative_prompt"]["instruction"]));
}

#[test]
fn dashboard_figures() {
    let d = compute_dashboard(&rows(), "en");
    assert_eq!(d["total_boreholes"], json!(2));
    assert_eq!(d["avg_final_depth_m"], json!(30.0));
    assert_eq!(d["avg_groundwater_depth_m"], json!(2.8));
    assert_eq!(d["total_meterage_m"], json!(60.0));
    assert_eq!(d["project_list"], json!(["Proyek Jalan Layang"]));
    assert_eq!(d["method_breakdown"], json!({"Wash Boring + SPT": 2}));
    assert_eq!(d["uscs_breakdown"], json!({"CL": 1, "SM": 1}));
    assert_eq!(d["top_contractor"], json!("PT GeoBore"));
    assert_eq!(
        d["period_range"],
        json!({"from": "2026-03-10", "to": "2026-03-12"})
    );
    assert_eq!(d["period_label"], json!("2026-03-10 to 2026-03-12"));
    assert_eq!(d["recent_reports"][0]["borehole_id"], json!("BH-2"));
    let keys: Vec<&String> = d.keys().collect();
    assert_eq!(
        keys,
        [
            "total_boreholes",
            "avg_final_depth_m",
            "avg_groundwater_depth_m",
            "total_meterage_m",
            "active_projects",
            "project_list",
            "method_breakdown",
            "uscs_breakdown",
            "top_contractor",
            "period_range",
            "period_label",
            "recent_reports"
        ]
    );
    let empty = compute_dashboard(&[], "id");
    assert_eq!(
        serde_json::to_string(&empty["total_meterage_m"]).unwrap(),
        "0"
    );
    assert_eq!(empty["period_label"], Value::Null);
    assert_eq!(
        compute_dashboard(&rows(), "id")["period_label"],
        json!("2026-03-10 s.d. 2026-03-12")
    );
}

#[test]
fn summary_text_in_indonesian_and_english() {
    let opts = |lang: &str| SummaryOptions {
        month: Some(3),
        year: Some(2026),
        lang: lang.into(),
        ..SummaryOptions::default()
    };
    let rows = [sample_report(json!({}))];
    let body = build_summary_report(&rows, "monthly", &opts("id"));
    assert_eq!(body["period_label"], json!("Maret 2026"));
    let text = body["text"].as_str().unwrap();
    assert!(text.starts_with("Ringkasan bulanan pengeboran tanah (Maret 2026)"));
    assert!(text.contains("Titik bor dikerjakan: 1"));
    let english = build_summary_report(&rows, "monthly", &opts("en"));
    assert_eq!(english["period_label"], json!("March 2026"));
    let text = english["text"].as_str().unwrap();
    assert_eq!(
        text,
        "Soil boring monthly summary (March 2026)\n- Boreholes executed: 1\n- Active projects: Proyek Jalan Layang\n\
- Sites logged: Zona A\n- Total meterage drilled: 30.0 m\n- Average final depth: 30.0 m\n\
- Average groundwater depth: 2.8 m\n- Average SPT N60: 14.0\n- Dominant methods: Wash Boring + SPT (1)\n\
- Dominant USCS classes: CL (1)\n\nHighlights:\n\
- 2026-03-10 | BH-001 at Proyek Jalan Layang (Zona A): depth 30.0 m"
    );
    assert_eq!(
        english["highlights"],
        json!(["2026-03-10 | BH-001 at Proyek Jalan Layang (Zona A): depth 30.0 m"])
    );
    let keys: Vec<&String> = english.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "period",
            "text",
            "stats",
            "highlights",
            "narrative",
            "narrative_prompt",
            "period_range",
            "period_label"
        ]
    );
    // Weekly with a range: the range asked for labels the summary, even without logs.
    let weekly = build_summary_report(
        &rows,
        "weekly",
        &SummaryOptions {
            start_date: NaiveDate::from_ymd_opt(2026, 4, 1),
            end_date: NaiveDate::from_ymd_opt(2026, 4, 7),
            lang: "en".into(),
            ..SummaryOptions::default()
        },
    );
    assert_eq!(weekly["period_label"], json!("2026-04-01 to 2026-04-07"));
    assert_eq!(weekly["stats"]["boreholes"], json!(0));
    assert_eq!(
        serde_json::to_string(&weekly["stats"]["total_meterage_m"]).unwrap(),
        "0"
    );
    assert!(weekly["text"]
        .as_str()
        .unwrap()
        .contains("- Total meterage drilled: 0 m\n- Average final depth: -\n"));
    assert!(weekly["narrative_prompt"].is_null());
}

#[test]
fn dates_follow_strptime() {
    let d = |s: &str| parse_date(Some(&json!(s)));
    assert_eq!(d("2026-03-10"), NaiveDate::from_ymd_opt(2026, 3, 10));
    assert_eq!(d(" 2026-3-1 "), NaiveDate::from_ymd_opt(2026, 3, 1));
    assert_eq!(d("10/03/2026"), NaiveDate::from_ymd_opt(2026, 3, 10));
    assert_eq!(d("2026/03/10"), NaiveDate::from_ymd_opt(2026, 3, 10));
    assert_eq!(d("2026-02-30"), None);
    assert_eq!(d("26-03-10"), None);
    assert_eq!(d("2026-03-10T00:00"), None);
    assert_eq!(d("2026-13-01"), None);
    assert_eq!(d(""), None);
    assert_eq!(
        strptime("2026-03- 1", DateFormat::YmdDash),
        NaiveDate::from_ymd_opt(2026, 3, 1)
    );
}

#[test]
fn narrative_context_is_sorted_indented_json() {
    let text = narrative_context(
        "T",
        &json!({"b": [1, {"z": 1, "a": []}], "a": {}, "c": "é", "d": 1.0}),
    );
    assert_eq!(
        text,
        "{\n  \"data\": {\n    \"a\": {},\n    \"b\": [\n      1,\n      {\n        \"a\": [],\n        \"z\": 1\n      }\n    ],\n    \"c\": \"\\u00e9\",\n    \"d\": 1.0\n  },\n  \"title\": \"T\"\n}"
    );
}

#[test]
fn csv_quoting_follows_python() {
    let fields: Vec<String> = ["a b", " x", "q\"x", "c,d", "n\nx", "", "é"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(csv_row(&fields), "a b, x,\"q\"\"x\",\"c,d\",\"n\nx\",,é\n");
}
