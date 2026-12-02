//! CSV-backed storage for borehole reports (port of `storage.py`).
//!
//! The CSV text lives in the document `reports.csv` (a file, or a row in Postgres), shared with
//! the Python server: it is read and written exactly like Python's `csv.DictReader` /
//! `csv.DictWriter(lineterminator="\n")` do (see [`crate::pycsv`]). Every read-modify-write holds
//! the document lock.
//!
//! The Python exceptions map to answers like `main.py`'s handlers: an unknown column
//! (`SchemaMismatchError`) and an ID that only matches several rows case-insensitively
//! (`AmbiguousReportError`) are `409` with the Python texts, on every endpoint that reads the log.

use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::records::Record;
use crate::{docstore, py, pycsv};

pub const DOC: &str = "reports.csv";

pub const HEADERS: [&str; 24] = [
    "BoreholeID",
    "ProjectName",
    "SiteName",
    "Latitude",
    "Longitude",
    "GroundElevation_mRL",
    "StartDate",
    "EndDate",
    "DrillingMethod",
    "DrillRig",
    "CoreSize",
    "BoreholeDiameter_mm",
    "TargetDepth_m",
    "FinalDepth_m",
    "CasingInstalled_mm",
    "GroundwaterDepth_m",
    "GroundwaterEncountered",
    "SoilDescription",
    "USCS_Class",
    "Avg_SPT_N60",
    "Contractor",
    "LoggingGeologist",
    "Remarks",
    "SubmittedBy",
];

/// Fields a client may never set or change directly.
pub const SERVER_MANAGED_FIELDS: [&str; 2] = ["BoreholeID", "SubmittedBy"];

/// `EDITABLE_FIELDS`: every column except the server-managed ones.
pub fn is_editable(name: &str) -> bool {
    HEADERS.contains(&name) && !SERVER_MANAGED_FIELDS.contains(&name)
}

/// `SchemaMismatchError` (answered 409).
pub fn schema_mismatch(unknown: &[String]) -> AppError {
    AppError::http(
        409,
        format!(
            "Existing reports.csv has unknown columns ({}). Migrate or remove the file before continuing.",
            unknown.join(", ")
        ),
    )
}

/// `AmbiguousReportError` (answered 409).
pub fn ambiguous(wanted: &str) -> AppError {
    AppError::http(
        409,
        format!(
            "Several logs match '{wanted}' when ignoring upper/lower case; use the exact BoreholeID or fix reports.csv."
        ),
    )
}

/// A CSV cell as `csv.writer` writes the value (`None` → empty, others `str()`).
pub fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => py::str_of(other),
    }
}

/// `_to_row`: exactly the CSV columns, empty when missing or `None`.
pub fn to_row(report: &Record) -> Record {
    HEADERS
        .iter()
        .map(|key| {
            let value = match report.get(*key) {
                None | Some(Value::Null) => Value::String(String::new()),
                Some(v) => v.clone(),
            };
            (key.to_string(), value)
        })
        .collect()
}

/// `_render_csv`: the header and one line per report.
pub fn render_csv(items: &[Record]) -> String {
    let mut out = String::new();
    let header: Vec<String> = HEADERS.iter().map(|h| h.to_string()).collect();
    pycsv::write_row(&mut out, &header);
    for item in items {
        let row = to_row(item);
        let cells: Vec<String> = HEADERS.iter().map(|h| cell(&row[*h])).collect();
        pycsv::write_row(&mut out, &cells);
    }
    out
}

/// `_read_raw`: the header and the rows as read (missing columns are `None`).
fn read_raw() -> AppResult<(Vec<String>, Vec<Record>)> {
    let Some(text) = docstore::read_text(DOC)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    // NUL bytes (from older versions or hand edits) are dropped, like the Python server does.
    let text = text.replace('\0', "");
    let (header, rows) =
        pycsv::dict_read(&text).map_err(|e| AppError::Internal(format!("reports.csv: {e}")))?;
    let items = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|(k, v)| (k, v.map_or(Value::Null, Value::String)))
                .collect()
        })
        .collect();
    Ok((header.unwrap_or_default(), items))
}

fn check_schema(header: &[String]) -> AppResult<()> {
    let unknown: Vec<String> = header
        .iter()
        .filter(|c| !HEADERS.contains(&c.as_str()))
        .cloned()
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(schema_mismatch(&unknown))
    }
}

fn read_checked() -> AppResult<Vec<Record>> {
    let (header, items) = read_raw()?;
    if !header.is_empty() {
        check_schema(&header)?;
    }
    Ok(items)
}

/// Every log, each with exactly the CSV columns.
pub fn load_reports() -> AppResult<Vec<Record>> {
    Ok(read_checked()?.iter().map(to_row).collect())
}

/// `_key`: `str(value or "").strip()`.
fn key_of(value: Option<&Value>) -> String {
    py::strip(&py::str_or_empty(value)).to_string()
}

/// Exact match first; otherwise a single case-insensitive match (several → 409).
fn find_index(items: &[Record], borehole_id: &str) -> AppResult<Option<usize>> {
    let wanted = py::strip(borehole_id).to_string();
    if let Some(i) = items
        .iter()
        .position(|row| key_of(row.get("BoreholeID")) == wanted)
    {
        return Ok(Some(i));
    }
    let lower = wanted.to_lowercase();
    let folded: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, row)| key_of(row.get("BoreholeID")).to_lowercase() == lower)
        .map(|(i, _)| i)
        .collect();
    if folded.len() > 1 {
        return Err(ambiguous(&wanted));
    }
    Ok(folded.first().copied())
}

/// One log by ID (exact spelling first, then a single case-insensitive match).
pub fn get_report(borehole_id: &str) -> AppResult<Option<Record>> {
    let items = read_checked()?;
    Ok(find_index(&items, borehole_id)?.map(|i| to_row(&items[i])))
}

/// Appends a new log. `Ok(false)` when the ID is taken (`DuplicateReportError`).
pub fn save_report(report: &Record, submitted_by: Option<&str>) -> AppResult<bool> {
    let mut payload = report.clone();
    if let Some(email) = submitted_by.filter(|e| !e.is_empty()) {
        payload.insert("SubmittedBy".into(), Value::String(email.to_string()));
    }
    let new_id = key_of(payload.get("BoreholeID")).to_lowercase();
    docstore::with_lock(DOC, || {
        let mut items = read_checked()?;
        if items
            .iter()
            .any(|r| key_of(r.get("BoreholeID")).to_lowercase() == new_id)
        {
            return Ok(false);
        }
        items.push(payload);
        write_reports(&items)?;
        Ok(true)
    })
}

/// Replaces the whole log (`_write_reports`).
pub fn write_reports(items: &[Record]) -> AppResult<()> {
    docstore::write_text(DOC, &render_csv(items), false)?;
    Ok(())
}

/// Removes the one log matching the ID and returns it (`None` when there is none).
/// `authorize` sees the row while the lock is held, so the checked row is the removed row.
pub fn delete_report(
    borehole_id: &str,
    authorize: impl FnOnce(&Record) -> AppResult<()>,
) -> AppResult<Option<Record>> {
    docstore::with_lock(DOC, || {
        let mut items = read_checked()?;
        let Some(index) = find_index(&items, borehole_id)? else {
            return Ok(None);
        };
        let removed = to_row(&items[index]);
        authorize(&removed)?;
        items.remove(index);
        write_reports(&items)?;
        Ok(Some(removed))
    })
}

/// Updates the editable fields of one log: `(before, after)`, or `None` when there is none.
/// `authorize` sees the row before and `validate` the merged row before it is written.
pub fn update_report(
    borehole_id: &str,
    updates: &Record,
    authorize: impl FnOnce(&Record) -> AppResult<()>,
    validate: impl FnOnce(&Record) -> AppResult<()>,
) -> AppResult<Option<(Record, Record)>> {
    docstore::with_lock(DOC, || {
        let mut items = read_checked()?;
        let Some(index) = find_index(&items, borehole_id)? else {
            return Ok(None);
        };
        let before = to_row(&items[index]);
        authorize(&before)?;
        let mut merged = items[index].clone();
        for (k, v) in updates {
            if is_editable(k) {
                merged.insert(k.clone(), v.clone());
            }
        }
        validate(&to_row(&merged))?;
        let after = to_row(&merged);
        items[index] = merged;
        write_reports(&items)?;
        Ok(Some((before, after)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rec(v: Value) -> Record {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn rendering_matches_python_dictwriter() {
        let rows = [rec(
            json!({"BoreholeID": "BH-1", "Remarks": "a, \"b\"\nc", "Latitude": null,
                               "GroundwaterEncountered": true, "FinalDepth_m": 30.0, "Extra": "x"}),
        )];
        let text = render_csv(&rows);
        let mut lines = text.split('\n');
        assert_eq!(lines.next().unwrap(), HEADERS.join(","));
        assert_eq!(
            text.split_once('\n').unwrap().1,
            "BH-1,,,,,,,,,,,,,30.0,,,True,,,,,,\"a, \"\"b\"\"\nc\",\n"
        );
    }

    #[test]
    fn find_index_exact_then_single_folded() {
        let items = vec![
            rec(json!({"BoreholeID": "bh-9"})),
            rec(json!({"BoreholeID": "BH-9"})),
            rec(json!({"BoreholeID": " BH-10 "})),
        ];
        assert_eq!(find_index(&items, "bh-9").unwrap(), Some(0));
        assert_eq!(find_index(&items, "BH-9").unwrap(), Some(1));
        assert_eq!(find_index(&items, "bh-10").unwrap(), Some(2));
        assert_eq!(find_index(&items, "nope").unwrap(), None);
        let err = find_index(&items, "Bh-9").unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
        assert_eq!(
            err.detail_text(),
            "Several logs match 'Bh-9' when ignoring upper/lower case; use the exact BoreholeID or fix reports.csv."
        );
    }

    #[test]
    fn schema_and_round_trip() {
        crate::docstore::init_for_unit_tests();
        docstore::with_lock(DOC, || -> AppResult<()> {
            docstore::write_text(DOC, "Foo,Bar\n1,2\n", false)?;
            let err = load_reports().unwrap_err();
            assert_eq!(
                err.detail_text(),
                "Existing reports.csv has unknown columns (Foo, Bar). Migrate or remove the file before continuing."
            );
            docstore::write_text(DOC, "BoreholeID,ProjectName\nBH-OLD,Legacy\n", false)?;
            assert!(save_report(&rec(json!({"BoreholeID": "BH-1", "ProjectName": "P"})), Some("a@b.c"))?);
            assert!(!save_report(&rec(json!({"BoreholeID": "bh-1"})), None)?);
            let ids: Vec<Value> = load_reports()?.iter().map(|r| r["BoreholeID"].clone()).collect();
            assert_eq!(ids, vec![json!("BH-OLD"), json!("BH-1")]);
            assert_eq!(
                docstore::read_text(DOC)?.unwrap().lines().next().unwrap(),
                HEADERS.join(",")
            );
            let bom = format!("\u{feff}{}\nBH-2,P\u{0}X\n", HEADERS.join(","));
            docstore::write_text(DOC, &bom, false)?;
            let rows = load_reports()?;
            assert_eq!(rows[0]["BoreholeID"], json!("BH-2"));
            assert_eq!(rows[0]["ProjectName"], json!("PX"));
            assert_eq!(rows[0]["SubmittedBy"], json!(""));
            let (before, after) = update_report(
                "bh-2",
                &rec(json!({"Remarks": "x", "BoreholeID": "HACK", "SubmittedBy": "me"})),
                |_| Ok(()),
                |_| Ok(()),
            )?
            .unwrap();
            assert_eq!((before["Remarks"].clone(), after["Remarks"].clone()), (json!(""), json!("x")));
            assert_eq!(after["BoreholeID"], json!("BH-2"));
            let denied = delete_report("BH-2", |_| Err(AppError::http(403, "no")));
            assert!(denied.is_err() && load_reports()?.len() == 1);
            assert!(delete_report("BH-2", |_| Ok(()))?.is_some());
            assert!(load_reports()?.is_empty());
            docstore::delete(DOC)?;
            Ok(())
        })
        .unwrap();
    }
}
