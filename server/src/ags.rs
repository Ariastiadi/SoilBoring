//! Export borehole logs as an AGS4 file (AGS Data Format, edition 4.1.1); port of `ags.py`.
//!
//! What the app records maps to AGS4 like this: PROJ (the project), LOCA (one row per borehole),
//! HDPH (the hole with method, rig, wireline barrel, contractor and logger), HDIA/CDIA (hole and
//! casing diameter), WSTG (groundwater), and from the depth data GEOL (strata), ISPT (SPT tests),
//! SAMP (samples) and CORE (core runs). Only standard groups and headings are used, so the file
//! validates against the AGS 4.1.1 standard dictionary. The output is byte-identical to the
//! Python server's `build_ags`.

use std::collections::{BTreeSet, HashMap};

use chrono::NaiveDate;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::calcbase::{fmt_g, parse_py_float, py_round};
use crate::details::SAMPLE_TYPES;
use crate::models::{core_size, strptime, ymd};
use crate::{config, py};

pub const AGS_EDITION: &str = "4.1.1";

/// Drilling methods offered by the app → (LOCA_TYPE code, HDPH_TYPE code, description).
const KNOWN_METHODS: [(&str, (&str, &str, &str)); 6] = [
    ("wash boring + spt", ("W", "W", "Wash boring")),
    ("rotary wash + spt", ("RO", "RO", "Rotary open hole")),
    ("hollow stem auger", ("AUGH", "AUGH", "Hollow Stem Auger")),
    ("coring + spt", ("RC", "RC", "Rotary cored")),
    (
        "cpt / cptu (sondir)",
        ("SCP", "SCP", "Static cone penetrometer"),
    ),
    ("hand auger", ("HA", "HA", "Hand Auger")),
];

/// USCS group → AGS4 standard legend code (GEOL_LEG); dual symbols use the first group.
const USCS_LEGEND: [(&str, (&str, &str)); 15] = [
    ("CL", ("201", "CLAY")),
    ("CH", ("201", "CLAY")),
    ("OH", ("229", "Organic CLAY")),
    ("ML", ("301", "SILT")),
    ("MH", ("301", "SILT")),
    ("OL", ("305", "Organic SILT")),
    ("SW", ("401", "SAND")),
    ("SP", ("401", "SAND")),
    ("SC", ("402", "Clayey SAND")),
    ("SM", ("403", "Silty SAND")),
    ("GW", ("501", "GRAVEL")),
    ("GP", ("501", "GRAVEL")),
    ("GC", ("502", "Clayey GRAVEL")),
    ("GM", ("503", "Silty GRAVEL")),
    ("PT", ("601", "PEAT")),
];

const STANDARD_LOCA_TYPES: [&str; 6] = ["W", "RO", "AUGH", "RC", "SCP", "HA"];
const STANDARD_HDPH_TYPES: [&str; 5] = ["W", "RO", "RC", "SCP", "HA"];

const UNIT_DESCRIPTIONS: [(&str, &str); 4] = [
    ("%", "percent"),
    ("m", "metre"),
    ("mm", "millimetre"),
    ("yyyy-mm-dd", "year month day"),
];
const TYPE_DESCRIPTIONS: [(&str, &str); 8] = [
    ("0DP", "Value; required number of decimal places, 0"),
    ("2DP", "Value; required number of decimal places, 2"),
    ("DMS", "Degrees: Minutes: Seconds"),
    ("DT", "Date time in international format"),
    ("ID", "Unique Identifier"),
    ("PA", "Text listed in ABBR Group"),
    ("PU", "Text listed in UNIT Group"),
    ("X", "Text"),
];

/// `(heading, unit, type)`.
type Heading = (&'static str, &'static str, &'static str);
/// One data row: heading → value.
type Row = HashMap<&'static str, String>;
/// `(name, headings, rows)`.
type Group = (&'static str, Vec<Heading>, Vec<Row>);

/// `AGSExportError`: the selection cannot be exported (the text is answered 404 or 409).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AgsExportError(pub String);

/// AGS4 files must be ASCII: accents are transliterated (é → e), other characters dropped,
/// whitespace runs become one space.
pub fn ascii(text: &str) -> String {
    let folded: String = text.nfkd().filter(char::is_ascii).collect();
    py::collapse_ws(&folded)
}

/// `_ascii(value)` of a JSON value (`None` → "").
pub fn ascii_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(v) => ascii(&py::str_of(v)),
    }
}

/// `float(value)` when finite (numbers, numeric text, booleans), else `None`.
pub fn number(value: Option<&Value>) -> Option<f64> {
    let x = match value? {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => parse_py_float(s),
        _ => None,
    }?;
    x.is_finite().then_some(x)
}

fn dp(value: Option<&Value>, places: usize) -> String {
    number(value).map_or(String::new(), |x| format!("{x:.places$}"))
}

fn dp_f(x: f64, places: usize) -> String {
    format!("{x:.places$}")
}

fn date(value: Option<&Value>) -> String {
    let text = py::strip(&py::str_or_empty(value)).to_string();
    for fmt in ["%Y-%m-%d", "%d/%m/%Y", "%Y/%m/%d"] {
        if let Some(d) = strptime(&text, fmt) {
            return ymd(d);
        }
    }
    String::new()
}

/// Python's `divmod` of floats.
pub fn py_divmod(vx: f64, wx: f64) -> (f64, f64) {
    let mut m = vx % wx;
    let mut div = (vx - m) / wx;
    if m != 0.0 {
        if (wx < 0.0) != (m < 0.0) {
            m += wx;
            div -= 1.0;
        }
    } else {
        m = 0.0f64.copysign(wx);
    }
    let floordiv = if div != 0.0 {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    } else {
        0.0f64.copysign(vx / wx)
    };
    (floordiv, m)
}

/// Decimal degrees → AGS4 DMS text, e.g. -6.17512 → "-06:10:30.43".
fn dms(value: Option<&Value>, limit: f64) -> String {
    let Some(x) = number(value) else {
        return String::new();
    };
    if x.abs() > limit {
        return String::new();
    }
    let sign = if x < 0.0 { "-" } else { "" };
    let total = py_round(x.abs() * 3600.0, 2);
    let (degrees, rest) = py_divmod(total, 3600.0);
    let (minutes, seconds) = py_divmod(rest, 60.0);
    let width = if limit > 90.0 { 3 } else { 2 };
    format!(
        "{sign}{:0width$}:{:02}:{seconds:05.2}",
        degrees as i64, minutes as i64
    )
}

fn project_id(name: &str) -> String {
    let mut slug = String::new();
    let mut in_run = false;
    for c in ascii(name).chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            in_run = false;
        } else if !in_run {
            slug.push('-');
            in_run = true;
        }
    }
    let slug = slug.trim_matches('-').to_uppercase();
    let slug = if slug.is_empty() {
        "PROJECT".to_string()
    } else {
        slug
    };
    slug.chars().take(40).collect()
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn render(groups: &[Group]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let line = |values: Vec<&str>| {
        values
            .iter()
            .map(|v| quote(v))
            .collect::<Vec<_>>()
            .join(",")
    };
    for (name, headings, rows) in groups {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(line(vec!["GROUP", name]));
        let mut h = vec!["HEADING"];
        h.extend(headings.iter().map(|x| x.0));
        lines.push(line(h));
        let mut u = vec!["UNIT"];
        u.extend(headings.iter().map(|x| x.1));
        lines.push(line(u));
        let mut t = vec!["TYPE"];
        t.extend(headings.iter().map(|x| x.2));
        lines.push(line(t));
        for row in rows {
            let mut d = vec!["DATA"];
            d.extend(
                headings
                    .iter()
                    .map(|x| row.get(x.0).map_or("", String::as_str)),
            );
            lines.push(line(d));
        }
    }
    // AGS4 rule 2a: every line ends with CR LF.
    lines.join("\r\n") + "\r\n"
}

/// Code per distinct method; unknown methods get M1, M2, ... described in ABBR.
fn method_codes(methods: &[String]) -> IndexMap<String, (String, String, String)> {
    let mut codes = IndexMap::new();
    let mut custom = 0;
    for method in methods {
        let key = py::strip(method).to_lowercase();
        if key.is_empty() || codes.contains_key(&key) {
            continue;
        }
        if let Some((_, (l, h, d))) = KNOWN_METHODS.iter().find(|(k, _)| *k == key) {
            codes.insert(key, (l.to_string(), h.to_string(), d.to_string()));
        } else {
            custom += 1;
            let code = format!("M{custom}");
            codes.insert(key, (code.clone(), code, ascii(method)));
        }
    }
    codes
}

fn legend(uscs: &str) -> Option<(&'static str, &'static str)> {
    let upper = py::strip(uscs).to_uppercase();
    let first = upper.split(['-', '/', ' ']).next().unwrap_or("");
    USCS_LEGEND
        .iter()
        .find(|(k, _)| *k == first)
        .map(|(_, v)| *v)
}

fn text(row: &Map<String, Value>, key: &str) -> String {
    py::str_or_empty(row.get(key))
}

fn summary_remark(row: &Map<String, Value>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if py::truthy_opt(row.get("USCS_Class")) {
        parts.push(format!("USCS: {}", ascii_value(row.get("USCS_Class"))));
    }
    if let Some(n) = number(row.get("Avg_SPT_N60")) {
        parts.push(format!("Average SPT N60: {}", fmt_g(n)));
    }
    let core = text(row, "CoreSize").to_uppercase();
    if let Some((_, diameter)) = core_size(&core) {
        parts.push(format!(
            "Core size: {core} wireline (core {} mm)",
            fmt_g(diameter)
        ));
    }
    if let Some(t) = number(row.get("TargetDepth_m")) {
        parts.push(format!("Target depth: {} m", fmt_g(t)));
    }
    if py::truthy_opt(row.get("SoilDescription")) {
        parts.push(format!("Soil: {}", ascii_value(row.get("SoilDescription"))));
    }
    if py::truthy_opt(row.get("Remarks")) {
        parts.push(format!("Remarks: {}", ascii_value(row.get("Remarks"))));
    }
    parts
        .iter()
        .map(|p| p.trim_end_matches('.'))
        .collect::<Vec<_>>()
        .join(". ")
}

/// `int(value or 0)` of a stored SPT value.
fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::String(s)) => py::strip(s).parse().unwrap_or(0),
        _ => 0,
    }
}

fn row(pairs: &[(&'static str, String)]) -> Row {
    pairs.iter().cloned().collect()
}

/// The producer name as it goes into the file: Python wrote it unconverted, so an organisation
/// name with accents made the export fail; here it is transliterated like every other text.
fn producer() -> String {
    let name = config::producer_name();
    if name.is_ascii() {
        name
    } else {
        ascii(&name)
    }
}

/// `(filename, AGS4 text)` for every log of `project`. `depth_data` maps BoreholeID → the
/// public depth data (`details::all_details`).
pub fn build_ags(
    project: &str,
    reports: &[Map<String, Value>],
    today: Option<NaiveDate>,
    depth_data: Option<&Map<String, Value>>,
) -> Result<(String, String), AgsExportError> {
    let wanted = py::strip(project).to_lowercase();
    let mut rows: Vec<&Map<String, Value>> = reports
        .iter()
        .filter(|r| py::strip(&text(r, "ProjectName")).to_lowercase() == wanted)
        .collect();
    if rows.is_empty() {
        return Err(AgsExportError(format!(
            "No borehole logs found for project '{project}'"
        )));
    }
    rows.sort_by_key(|r| text(r, "BoreholeID"));

    let first_name = text(rows[0], "ProjectName");
    let project_name = py::strip(if first_name.is_empty() {
        project
    } else {
        &first_name
    })
    .to_string();
    let proj_id = project_id(&project_name);
    let methods = method_codes(
        &rows
            .iter()
            .map(|r| text(r, "DrillingMethod"))
            .collect::<Vec<_>>(),
    );
    let codes_for = |r: &Map<String, Value>| -> (String, String) {
        methods
            .get(&py::strip(&text(r, "DrillingMethod")).to_lowercase())
            .map_or((String::new(), String::new()), |(l, h, _)| {
                (l.clone(), h.clone())
            })
    };
    let sites: BTreeSet<String> = rows
        .iter()
        .filter(|r| py::truthy_opt(r.get("SiteName")))
        .map(|r| ascii_value(r.get("SiteName")))
        .collect();
    let contractors: BTreeSet<String> = rows
        .iter()
        .filter(|r| py::truthy_opt(r.get("Contractor")))
        .map(|r| ascii_value(r.get("Contractor")))
        .collect();
    let producer = producer();

    let proj: Group = (
        "PROJ",
        vec![
            ("PROJ_ID", "", "ID"),
            ("PROJ_NAME", "", "X"),
            ("PROJ_LOC", "", "X"),
            ("PROJ_CONT", "", "X"),
            ("PROJ_MEMO", "", "X"),
        ],
        vec![row(&[
            ("PROJ_ID", proj_id.clone()),
            ("PROJ_NAME", ascii(&project_name)),
            (
                "PROJ_LOC",
                sites.iter().cloned().collect::<Vec<_>>().join("; "),
            ),
            (
                "PROJ_CONT",
                contractors.iter().cloned().collect::<Vec<_>>().join("; "),
            ),
            (
                "PROJ_MEMO",
                format!("Exported from {producer} daily borehole logs"),
            ),
        ])],
    );
    let tran: Group = (
        "TRAN",
        vec![
            ("TRAN_ISNO", "", "X"),
            ("TRAN_DATE", "yyyy-mm-dd", "DT"),
            ("TRAN_PROD", "", "X"),
            ("TRAN_STAT", "", "X"),
            ("TRAN_DESC", "", "X"),
            ("TRAN_AGS", "", "X"),
            ("TRAN_RECV", "", "X"),
            ("TRAN_DLIM", "", "X"),
            ("TRAN_RCON", "", "X"),
        ],
        vec![row(&[
            ("TRAN_ISNO", "1".into()),
            ("TRAN_DATE", ymd(today.unwrap_or_else(config::local_today))),
            ("TRAN_PROD", producer.clone()),
            ("TRAN_STAT", "Preliminary".into()),
            ("TRAN_DESC", "Borehole summary from daily logs".into()),
            ("TRAN_AGS", AGS_EDITION.into()),
            ("TRAN_RECV", "Not specified".into()),
            ("TRAN_DLIM", "|".into()),
            ("TRAN_RCON", "+".into()),
        ])],
    );

    // IDs must stay unique after the ASCII conversion (e.g. "BH-é1" and "BH-e1").
    let mut seen: HashMap<String, String> = HashMap::new();
    for r in &rows {
        let original = text(r, "BoreholeID");
        let converted = ascii(&original);
        if converted.is_empty() {
            return Err(AgsExportError(format!(
                "BoreholeID '{original}' has no ASCII characters; rename it before exporting"
            )));
        }
        if let Some(other) = seen.get(&converted.to_lowercase()) {
            return Err(AgsExportError(format!(
                "BoreholeIDs '{other}' and '{original}' become the same AGS4 ID '{converted}'; rename one before exporting"
            )));
        }
        seen.insert(converted.to_lowercase(), original);
    }

    let empty = Map::new();
    let (mut loca_rows, mut hdph_rows, mut hdia_rows, mut cdia_rows, mut wstg_rows) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut geol_rows, mut ispt_rows, mut samp_rows, mut core_rows) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for r in &rows {
        let loca_id = ascii_value(r.get("BoreholeID"));
        let depth = depth_data
            .and_then(|d| d.get(&text(r, "BoreholeID")))
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let list = |key: &str| -> Vec<&Map<String, Value>> {
            depth
                .get(key)
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_object).collect())
                .unwrap_or_default()
        };
        for layer in list("layers") {
            let uscs = ascii_value(layer.get("uscs"));
            let leg = legend(&uscs);
            let desc = ascii_value(layer.get("description"));
            geol_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("GEOL_TOP", dp(layer.get("top"), 2)),
                ("GEOL_BASE", dp(layer.get("base"), 2)),
                (
                    "GEOL_DESC",
                    if desc.is_empty() {
                        leg.map_or(String::new(), |l| l.1.into())
                    } else {
                        desc
                    },
                ),
                ("GEOL_LEG", leg.map_or(String::new(), |l| l.0.into())),
                (
                    "GEOL_REM",
                    if uscs.is_empty() {
                        String::new()
                    } else {
                        format!("USCS: {uscs}")
                    },
                ),
            ]));
        }
        for test in list("spt") {
            let (seat, inc1) = (int_of(test.get("seat")), int_of(test.get("inc1")));
            let inc2 = test.get("inc2").filter(|v| !v.is_null());
            let n_value = inc1 + int_of(inc2);
            let pen = test.get("penetration_mm");
            let test_pen = if py::truthy_opt(pen) {
                int_of(pen)
            } else {
                300
            };
            let reported = if test_pen < 300 {
                format!("{n_value}/{test_pen}mm")
            } else {
                format!("N={n_value}")
            };
            // The two 150 mm test increments with their penetration (INC3/PEN3, INC4/PEN4), so
            // the blows per increment survive an export and a later import.
            let first_pen = if inc2.is_none() { test_pen } else { 150 };
            let mut out = row(&[
                ("ISPT_INC1", seat.to_string()),
                ("ISPT_PEN1", "150".into()),
                ("ISPT_INC3", inc1.to_string()),
                ("ISPT_PEN3", first_pen.to_string()),
            ]);
            if inc2.is_some() {
                out.insert("ISPT_INC4", int_of(inc2).to_string());
                out.insert("ISPT_PEN4", (test_pen - 150).max(0).to_string());
            }
            out.extend(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("ISPT_TOP", dp(test.get("depth"), 2)),
                ("ISPT_SEAT", seat.to_string()),
                ("ISPT_MAIN", n_value.to_string()),
                ("ISPT_NPEN", (150 + test_pen).to_string()),
                ("ISPT_NVAL", n_value.to_string()),
                ("ISPT_REP", reported),
                ("ISPT_TYPE", "S".into()),
                ("ISPT_REM", ascii_value(test.get("remarks"))),
            ]));
            ispt_rows.push(out);
        }
        let samples = list("samples");
        let mut type_counts: HashMap<String, usize> = HashMap::new();
        // Generated references (D1, D2 ...) skip any reference the user typed.
        let mut used_refs: std::collections::HashSet<String> = samples
            .iter()
            .map(|s| ascii_value(s.get("ref")))
            .filter(|r| !r.is_empty())
            .map(|r| r.to_uppercase())
            .collect();
        for sample in samples {
            let code = py::str_or_empty(sample.get("type")).to_uppercase();
            if !SAMPLE_TYPES.iter().any(|(c, _)| *c == code) {
                continue;
            }
            let mut reference = ascii_value(sample.get("ref"));
            while reference.is_empty() {
                let count = type_counts.entry(code.clone()).or_insert(0);
                *count += 1;
                let candidate = format!("{code}{count}");
                if !used_refs.contains(&candidate.to_uppercase()) {
                    used_refs.insert(candidate.to_uppercase());
                    reference = candidate;
                }
            }
            let top = dp(sample.get("top"), 2);
            samp_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("SAMP_TOP", top.clone()),
                ("SAMP_ID", format!("{loca_id}-{reference}-{top}")),
                ("SAMP_REF", reference),
                ("SAMP_TYPE", code),
                ("SAMP_BASE", dp(sample.get("base"), 2)),
                ("SAMP_REM", ascii_value(sample.get("remarks"))),
            ]));
        }
        let core = text(r, "CoreSize").to_uppercase();
        let size = core_size(&core);
        for run in list("core") {
            core_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("CORE_TOP", dp(run.get("top"), 2)),
                ("CORE_BASE", dp(run.get("base"), 2)),
                ("CORE_PREC", dp(run.get("tcr"), 0)),
                ("CORE_SREC", dp(run.get("scr"), 0)),
                ("CORE_RQD", dp(run.get("rqd"), 0)),
                ("CORE_DIAM", size.map_or(String::new(), |(_, d)| dp_f(d, 0))),
                ("CORE_REM", ascii_value(run.get("remarks"))),
            ]));
        }
        let (loca_type, hdph_type) = codes_for(r);
        let final_depth = dp(r.get("FinalDepth_m"), 2);
        let has_lat = number(r.get("Latitude")).is_some();
        loca_rows.push(row(&[
            ("LOCA_ID", loca_id.clone()),
            ("LOCA_TYPE", loca_type),
            ("LOCA_GL", dp(r.get("GroundElevation_mRL"), 2)),
            ("LOCA_REM", summary_remark(r)),
            ("LOCA_FDEP", final_depth.clone()),
            ("LOCA_STAR", date(r.get("StartDate"))),
            ("LOCA_ENDD", date(r.get("EndDate"))),
            ("LOCA_LOCA", ascii_value(r.get("SiteName"))),
            ("LOCA_LAT", dms(r.get("Latitude"), 90.0)),
            ("LOCA_LON", dms(r.get("Longitude"), 180.0)),
            (
                "LOCA_LLZ",
                if has_lat {
                    "WGS84".into()
                } else {
                    String::new()
                },
            ),
        ]));
        if !final_depth.is_empty() && !hdph_type.is_empty() {
            hdph_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("HDPH_TOP", "0.00".into()),
                ("HDPH_BASE", final_depth.clone()),
                ("HDPH_TYPE", hdph_type),
                ("HDPH_EXC", ascii_value(r.get("DrillRig"))),
                (
                    "HDPH_BTYP",
                    if size.is_some() {
                        format!("{core} wireline")
                    } else {
                        String::new()
                    },
                ),
                ("HDPH_LOG", ascii_value(r.get("LoggingGeologist"))),
                ("HDPH_METH", ascii_value(r.get("DrillingMethod"))),
                ("HDPH_CONT", ascii_value(r.get("Contractor"))),
            ]));
        }
        let mut diameter = number(r.get("BoreholeDiameter_mm"));
        let mut diameter_note = String::new();
        if !diameter.is_some_and(|d| d != 0.0 && d > 0.0) {
            if let Some((hole, _)) = size {
                diameter = Some(hole);
                diameter_note = format!("Nominal {core} wireline hole size");
            }
        }
        if let Some(d) = diameter.filter(|d| !final_depth.is_empty() && *d != 0.0 && *d > 0.0) {
            hdia_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("HDIA_DPTH", final_depth.clone()),
                ("HDIA_DIAM", dp_f(d, 0)),
                ("HDIA_REM", diameter_note),
            ]));
        }
        if let Some(c) =
            number(r.get("CasingInstalled_mm")).filter(|c| !final_depth.is_empty() && *c > 0.0)
        {
            cdia_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("CDIA_DPTH", final_depth.clone()),
                ("CDIA_DIAM", dp_f(c, 0)),
                (
                    "CDIA_REM",
                    "Casing depth not recorded in the daily log; final hole depth shown".into(),
                ),
            ]));
        }
        let gw_text = r
            .get("GroundwaterEncountered")
            .map_or("None".to_string(), py::str_of);
        let groundwater =
            ["true", "yes", "1"].contains(&py::strip(&gw_text).to_lowercase().as_str());
        let gw_depth = dp(r.get("GroundwaterDepth_m"), 2);
        if groundwater && !gw_depth.is_empty() {
            wstg_rows.push(row(&[
                ("LOCA_ID", loca_id.clone()),
                ("WSTG_DPTH", gw_depth),
                ("WSTG_REM", "Groundwater depth from daily log".into()),
            ]));
        }
    }

    // ABBR, TYPE and UNIT must list exactly what the file uses (AGS4 rule 7 heading order).
    let mut used_codes: BTreeSet<(String, String)> = BTreeSet::new();
    for (group_rows, heading) in [
        (&loca_rows, "LOCA_TYPE"),
        (&hdph_rows, "HDPH_TYPE"),
        (&geol_rows, "GEOL_LEG"),
        (&ispt_rows, "ISPT_TYPE"),
        (&samp_rows, "SAMP_TYPE"),
    ] {
        for r in group_rows.iter() {
            if let Some(code) = r.get(heading).filter(|c| !c.is_empty()) {
                used_codes.insert((heading.to_string(), code.clone()));
            }
        }
    }
    let mut descriptions: HashMap<(String, String), String> = HashMap::new();
    descriptions.insert(("ISPT_TYPE".into(), "S".into()), "Split spoon".into());
    for (code, desc) in SAMPLE_TYPES {
        descriptions.insert(("SAMP_TYPE".into(), code.into()), desc.into());
    }
    for (_, (code, desc)) in USCS_LEGEND {
        descriptions.insert(("GEOL_LEG".into(), code.into()), desc.into());
    }
    let mut standard: std::collections::HashSet<(String, String)> =
        descriptions.keys().cloned().collect();
    standard.extend(
        STANDARD_LOCA_TYPES
            .iter()
            .map(|c| ("LOCA_TYPE".to_string(), c.to_string())),
    );
    standard.extend(
        STANDARD_HDPH_TYPES
            .iter()
            .map(|c| ("HDPH_TYPE".to_string(), c.to_string())),
    );
    for (loca_code, hdph_code, desc) in methods.values() {
        descriptions.insert(("LOCA_TYPE".into(), loca_code.clone()), desc.clone());
        descriptions.insert(("HDPH_TYPE".into(), hdph_code.clone()), desc.clone());
    }
    let abbr_rows: Vec<Row> = used_codes
        .iter()
        .map(|(heading, code)| {
            let key = (heading.clone(), code.clone());
            row(&[
                ("ABBR_HDNG", heading.clone()),
                ("ABBR_CODE", code.clone()),
                (
                    "ABBR_DESC",
                    descriptions
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| code.clone()),
                ),
                (
                    "ABBR_LIST",
                    if standard.contains(&key) {
                        "AGS4".into()
                    } else {
                        producer.clone()
                    },
                ),
            ])
        })
        .collect();

    let mut content: Vec<Group> = vec![proj, tran];
    content.push((
        "LOCA",
        vec![
            ("LOCA_ID", "", "ID"),
            ("LOCA_TYPE", "", "PA"),
            ("LOCA_GL", "m", "2DP"),
            ("LOCA_REM", "", "X"),
            ("LOCA_FDEP", "m", "2DP"),
            ("LOCA_STAR", "yyyy-mm-dd", "DT"),
            ("LOCA_ENDD", "yyyy-mm-dd", "DT"),
            ("LOCA_LAT", "", "DMS"),
            ("LOCA_LON", "", "DMS"),
            ("LOCA_LLZ", "", "X"),
            ("LOCA_LOCA", "", "X"),
        ],
        loca_rows,
    ));
    let optional: [Group; 8] = [
        (
            "HDPH",
            vec![
                ("LOCA_ID", "", "ID"),
                ("HDPH_TOP", "m", "2DP"),
                ("HDPH_BASE", "m", "2DP"),
                ("HDPH_TYPE", "", "PA"),
                ("HDPH_EXC", "", "X"),
                ("HDPH_BTYP", "", "X"),
                ("HDPH_LOG", "", "X"),
                ("HDPH_METH", "", "X"),
                ("HDPH_CONT", "", "X"),
            ],
            hdph_rows,
        ),
        (
            "HDIA",
            vec![
                ("LOCA_ID", "", "ID"),
                ("HDIA_DPTH", "m", "2DP"),
                ("HDIA_DIAM", "mm", "0DP"),
                ("HDIA_REM", "", "X"),
            ],
            hdia_rows,
        ),
        (
            "CDIA",
            vec![
                ("LOCA_ID", "", "ID"),
                ("CDIA_DPTH", "m", "2DP"),
                ("CDIA_DIAM", "mm", "0DP"),
                ("CDIA_REM", "", "X"),
            ],
            cdia_rows,
        ),
        (
            "CORE",
            vec![
                ("LOCA_ID", "", "ID"),
                ("CORE_TOP", "m", "2DP"),
                ("CORE_BASE", "m", "2DP"),
                ("CORE_PREC", "%", "0DP"),
                ("CORE_SREC", "%", "0DP"),
                ("CORE_RQD", "%", "0DP"),
                ("CORE_DIAM", "mm", "0DP"),
                ("CORE_REM", "", "X"),
            ],
            core_rows,
        ),
        (
            "GEOL",
            vec![
                ("LOCA_ID", "", "ID"),
                ("GEOL_TOP", "m", "2DP"),
                ("GEOL_BASE", "m", "2DP"),
                ("GEOL_DESC", "", "X"),
                ("GEOL_LEG", "", "PA"),
                ("GEOL_REM", "", "X"),
            ],
            geol_rows,
        ),
        (
            "ISPT",
            vec![
                ("LOCA_ID", "", "ID"),
                ("ISPT_TOP", "m", "2DP"),
                ("ISPT_SEAT", "", "0DP"),
                ("ISPT_MAIN", "", "0DP"),
                ("ISPT_NPEN", "mm", "0DP"),
                ("ISPT_NVAL", "", "0DP"),
                ("ISPT_REP", "", "X"),
                ("ISPT_TYPE", "", "PA"),
                ("ISPT_INC1", "", "0DP"),
                ("ISPT_INC3", "", "0DP"),
                ("ISPT_INC4", "", "0DP"),
                ("ISPT_PEN1", "mm", "0DP"),
                ("ISPT_PEN3", "mm", "0DP"),
                ("ISPT_PEN4", "mm", "0DP"),
                ("ISPT_REM", "", "X"),
            ],
            ispt_rows,
        ),
        (
            "SAMP",
            vec![
                ("LOCA_ID", "", "ID"),
                ("SAMP_TOP", "m", "2DP"),
                ("SAMP_REF", "", "X"),
                ("SAMP_TYPE", "", "PA"),
                ("SAMP_ID", "", "ID"),
                ("SAMP_BASE", "m", "2DP"),
                ("SAMP_REM", "", "X"),
            ],
            samp_rows,
        ),
        (
            "WSTG",
            vec![
                ("LOCA_ID", "", "ID"),
                ("WSTG_DPTH", "m", "2DP"),
                ("WSTG_REM", "", "X"),
            ],
            wstg_rows,
        ),
    ];
    content.extend(optional.into_iter().filter(|g| !g.2.is_empty()));
    if !abbr_rows.is_empty() {
        content.push((
            "ABBR",
            vec![
                ("ABBR_HDNG", "", "X"),
                ("ABBR_CODE", "", "X"),
                ("ABBR_DESC", "", "X"),
                ("ABBR_LIST", "", "X"),
            ],
            abbr_rows,
        ));
    }
    let mut used_types: BTreeSet<&str> = ["X", "PU"].into_iter().collect();
    let mut used_units: BTreeSet<&str> = BTreeSet::new();
    for (_, headings, _) in &content {
        for (_, unit, kind) in headings {
            used_types.insert(kind);
            if !unit.is_empty() {
                used_units.insert(unit);
            }
        }
    }
    let describe = |table: &[(&str, &'static str)], key: &str| {
        table
            .iter()
            .find(|(k, _)| *k == key)
            .map_or("", |(_, d)| *d)
            .to_string()
    };
    content.push((
        "TYPE",
        vec![("TYPE_TYPE", "", "X"), ("TYPE_DESC", "", "X")],
        used_types
            .iter()
            .map(|t| {
                row(&[
                    ("TYPE_TYPE", t.to_string()),
                    ("TYPE_DESC", describe(&TYPE_DESCRIPTIONS, t)),
                ])
            })
            .collect(),
    ));
    content.push((
        "UNIT",
        vec![("UNIT_UNIT", "", "X"), ("UNIT_DESC", "", "X")],
        used_units
            .iter()
            .map(|u| {
                row(&[
                    ("UNIT_UNIT", u.to_string()),
                    ("UNIT_DESC", describe(&UNIT_DESCRIPTIONS, u)),
                ])
            })
            .collect(),
    ));
    Ok((format!("{proj_id}.ags"), render(&content)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn sample_report(overrides: Value) -> Map<String, Value> {
        let mut base = json!({
            "BoreholeID": "BH-001", "ProjectName": "Proyek Jalan Layang", "SiteName": "Zona A",
            "Latitude": "-6.176", "Longitude": "106.865", "StartDate": "2026-03-10", "EndDate": "2026-03-11",
            "DrillingMethod": "Wash Boring + SPT", "FinalDepth_m": "30.0", "TargetDepth_m": "30",
            "GroundwaterEncountered": true, "GroundwaterDepth_m": "2.8", "USCS_Class": "CL",
            "Avg_SPT_N60": "14", "Contractor": "PT GeoBore", "Remarks": "Lapisan lempung, lunak",
        })
        .as_object()
        .cloned()
        .unwrap();
        for (k, v) in overrides.as_object().cloned().unwrap() {
            base.insert(k, v);
        }
        base
    }

    #[test]
    fn helpers_match_python() {
        assert_eq!(dms(Some(&json!("-6.175123")), 90.0), "-06:10:30.44");
        assert_eq!(dms(Some(&json!("106.865201")), 180.0), "106:51:54.72");
        assert_eq!(dms(Some(&json!("95")), 90.0), "");
        assert_eq!(project_id("Jembatan Kali"), "JEMBATAN-KALI");
        assert_eq!(project_id("  ---  "), "PROJECT");
        assert_eq!(ascii("  Andi  Pérez\t"), "Andi Perez");
        assert_eq!(date(Some(&json!("5/3/2026"))), "2026-03-05");
        assert_eq!(py_divmod(-7.5, 2.0), (-4.0, 0.5));
        assert_eq!(dp_f(36.5, 0), "36");
        assert_eq!(legend("CL-ML"), Some(("201", "CLAY")));
    }

    #[test]
    fn ids_that_collide_after_ascii_conversion_are_refused() {
        let rows = [
            sample_report(json!({"BoreholeID": "BH-é1"})),
            sample_report(json!({"BoreholeID": "BH-e1"})),
        ];
        let err = build_ags("Proyek Jalan Layang", &rows, None, None).unwrap_err();
        assert_eq!(
            err.0,
            "BoreholeIDs 'BH-e1' and 'BH-é1' become the same AGS4 ID 'BH-e1'; rename one before exporting"
        );
        assert_eq!(
            build_ags("Nope", &rows, None, None).unwrap_err().0,
            "No borehole logs found for project 'Nope'"
        );
    }
}
