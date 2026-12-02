//! Import an AGS4 file into borehole logs, depth data and laboratory results (port of
//! `ags_import.py`), the counterpart of [`crate::ags`].
//!
//! 1. [`parse`]: the AGS4 structure (GROUP / HEADING / UNIT / TYPE / DATA lines, AGS4 rules 1-5),
//!    with a light reader for AGS3 files ("**GROUP", "*HEADING", <UNITS>, <CONT>).
//! 2. [`build_plan`]: checks the key fields (rule 10a), the parent rows (rule 10c) and the units,
//!    converts what it can, and maps every borehole (LOCA) to a log, its depth data and the
//!    laboratory groups to lab test results. Nothing is stored; this is the preview.
//! 3. [`apply`]: stores the plan with the functions the app uses, skipping or overwriting
//!    boreholes that already exist.
//!
//! Messages are `{"text": English template, "params": {...}}` so the interface can translate them.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::ags::ascii;
use crate::calcbase::{parse_py_float, py_round, py_sum};
use crate::error::{AppError, AppResult};
use crate::models::{core_size, strptime, validate_report, ymd};
use crate::records::{self, Record};
use crate::{audit, config, details, docstore, entities, py, pycsv, sheets, storage};

pub const MAX_CHARS: usize = 4_000_000;
pub const MAX_DATA_ROWS: usize = 60_000;
pub const MAX_MESSAGES: usize = 150;

/// `AGSImportError`: the file cannot be read at all (answered 422).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AgsImportError(pub String);

/// `msg(text, **params)`: parameters keep their order and are sent as text.
pub fn msg(text: &str, params: &[(&str, String)]) -> Value {
    let p: Map<String, Value> = params
        .iter()
        .map(|(k, v)| (k.to_string(), Value::String(v.clone())))
        .collect();
    json!({"text": text, "params": p})
}

fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

// --------------------------------------------------------------------------- 1. parsing

/// One data row: heading → value as read (with `_line`, the line number).
pub type Row = IndexMap<String, String>;

#[derive(Debug, Clone, Default)]
pub struct Group {
    pub name: String,
    pub line: usize,
    pub headings: Vec<String>,
    pub units: IndexMap<String, String>,
    pub types: IndexMap<String, String>,
    pub rows: Vec<Row>,
    pub has_unit: bool,
    pub has_type: bool,
}

#[derive(Debug, Clone)]
pub struct Parsed {
    pub fmt: &'static str,
    pub groups: IndexMap<String, Group>,
    pub errors: Vec<Value>,
    pub warnings: Vec<Value>,
}

/// Error and warning lists with a cap, so a broken file cannot flood the preview.
#[derive(Default)]
struct Log {
    errors: Vec<Value>,
    warnings: Vec<Value>,
    dropped: usize,
}

impl Log {
    fn error(&mut self, text: &str, params: &[(&str, String)]) {
        if self.errors.len() < MAX_MESSAGES {
            self.errors.push(msg(text, params));
        } else {
            self.dropped += 1;
        }
    }

    fn warn(&mut self, text: &str, params: &[(&str, String)]) {
        if self.warnings.len() < MAX_MESSAGES {
            self.warnings.push(msg(text, params));
        } else {
            self.dropped += 1;
        }
    }
}

/// `^"(?:[^"]|"")*"(?:,"(?:[^"]|"")*")*$`: every field in double quotes.
fn quoted_line(line: &str) -> bool {
    // 0: expecting the opening quote, 1: inside a field, 2: a quote inside a field.
    let mut state = 0;
    for c in line.chars() {
        state = match (state, c) {
            (0, '"') => 1,
            (0, _) => return false,
            (1, '"') => 2,
            (1, _) => 1,
            (2, '"') => 1,
            (2, ',') => 0,
            _ => return false,
        };
    }
    state == 2
}

fn group_name_ok(name: &str) -> bool {
    name.len() == 4
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Python's `str.splitlines()`.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        out.push(&text[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r' {
            if let Some((j, '\n')) = chars.peek().copied() {
                chars.next();
                end = j + 1;
            }
        }
        start = end;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn split(line: &str) -> Result<Vec<String>, pycsv::CsvError> {
    pycsv::split_line(line)
}

/// Reads the AGS4 (or AGS3) structure of a file.
pub fn parse(text: &str) -> Result<Parsed, AgsImportError> {
    if py::len(text) > MAX_CHARS {
        return Err(AgsImportError(
            "The file is too large (at most 4 MB)".into(),
        ));
    }
    let text = text.trim_start_matches('\u{feff}');
    if py::strip(text).is_empty() {
        return Err(AgsImportError("The file is empty".into()));
    }
    let mut log = Log::default();
    if !text.is_ascii() {
        log.warn(
            "The file has non-ASCII characters (AGS4 rule 1); they are kept as read.",
            &[],
        );
    }
    if text.contains('\n') && !text.contains("\r\n") {
        log.warn(
            "Lines end without CR LF (AGS4 rule 2a); the file is read anyway.",
            &[],
        );
    }
    let lines = splitlines(text);
    let first = lines
        .iter()
        .map(|l| py::strip(l))
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if first.starts_with("\"**") {
        return parse_ags3(&lines, log);
    }
    if !first.starts_with("\"GROUP\"") {
        return Err(AgsImportError(
            "This is not an AGS4 file: the first line must be a GROUP line".into(),
        ));
    }
    let mut groups: IndexMap<String, Group> = IndexMap::new();
    let mut current: Option<String> = None;
    let mut skipping = false;
    let mut unquoted = 0usize;
    let mut count = 0usize;
    for (index, raw) in lines.iter().enumerate() {
        let no = index + 1;
        let line = py::strip(raw);
        if line.is_empty() {
            continue;
        }
        if !quoted_line(line) {
            unquoted += 1;
        }
        let Ok(fields) = split(line) else {
            log.error(
                "Line {line} cannot be read; it is skipped.",
                &[("line", s(no))],
            );
            continue;
        };
        let kind = fields.first().map_or("", |f| py::strip(f)).to_string();
        if kind == "GROUP" {
            let name = fields.get(1).map_or("", |f| py::strip(f)).to_string();
            if !group_name_ok(&name) {
                log.warn(
                    "Line {line}: group name '{group}' is not 4 capital letters or digits (AGS4 rule 19).",
                    &[("line", s(no)), ("group", name.clone())],
                );
            }
            if groups.contains_key(&name) {
                log.error(
                    "Group {group} appears more than once (AGS4 rule 3); the second one is skipped.",
                    &[("group", name)],
                );
                skipping = true;
                current = None;
                continue;
            }
            skipping = false;
            groups.insert(
                name.clone(),
                Group {
                    name: name.clone(),
                    line: no,
                    ..Group::default()
                },
            );
            current = Some(name);
            continue;
        }
        if skipping {
            continue;
        }
        let Some(group) = current.as_ref().and_then(|n| groups.get_mut(n)) else {
            log.error(
                "Line {line} is outside a group; it is skipped.",
                &[("line", s(no))],
            );
            continue;
        };
        let mut values: Vec<String> = fields.iter().skip(1).cloned().collect();
        match kind.as_str() {
            "HEADING" => {
                if !group.headings.is_empty() {
                    log.error(
                        "Group {group} has two HEADING rows (AGS4 rule 3).",
                        &[("group", group.name.clone())],
                    );
                    continue;
                }
                let mut seen: HashSet<&str> = HashSet::new();
                for h in &values {
                    if seen.contains(h.as_str()) {
                        log.error(
                            "Group {group}: heading {heading} appears twice (AGS4 rule 9).",
                            &[("group", group.name.clone()), ("heading", h.clone())],
                        );
                    }
                    seen.insert(h);
                }
                group.headings = values.iter().map(|h| py::strip(h).to_string()).collect();
            }
            "UNIT" | "TYPE" => {
                if group.headings.is_empty() {
                    log.error(
                        "Group {group}: {row} row before the HEADING row (AGS4 rule 3).",
                        &[("group", group.name.clone()), ("row", kind.clone())],
                    );
                    continue;
                }
                let n = group.headings.len();
                if values.len() != n {
                    log.error(
                        "Line {line} ({group}): the {row} row has {n} fields and the HEADING row {m} (AGS4 rule 4).",
                        &[("line", s(no)), ("group", group.name.clone()), ("row", kind.clone()),
                          ("n", s(values.len())), ("m", s(n))],
                    );
                    values.resize(values.len().max(n), String::new());
                    values.truncate(n);
                }
                let pairs: Vec<(String, String)> = group
                    .headings
                    .iter()
                    .cloned()
                    .zip(values.iter().map(|v| py::strip(v).to_string()))
                    .collect();
                let target = if kind == "UNIT" {
                    &mut group.units
                } else {
                    &mut group.types
                };
                target.extend(pairs);
                if kind == "UNIT" {
                    group.has_unit = true;
                } else {
                    group.has_type = true;
                }
            }
            "DATA" => {
                if group.headings.is_empty() {
                    log.error(
                        "Group {group}: DATA row before the HEADING row (AGS4 rule 3); it is skipped.",
                        &[("group", group.name.clone())],
                    );
                    continue;
                }
                if values.len() != group.headings.len() {
                    log.error(
                        "Line {line} ({group}): the DATA row has {n} fields and the HEADING row {m} (AGS4 rule 4); the row is skipped.",
                        &[("line", s(no)), ("group", group.name.clone()), ("n", s(values.len())),
                          ("m", s(group.headings.len()))],
                    );
                    continue;
                }
                count += 1;
                if count > MAX_DATA_ROWS {
                    return Err(AgsImportError(
                        "The file has too many data rows (at most 60 000)".into(),
                    ));
                }
                let mut row: Row = group.headings.iter().cloned().zip(values).collect();
                row.insert("_line".into(), s(no));
                group.rows.push(row);
            }
            _ => {
                log.error(
                    "Line {line} starts with '{word}' instead of GROUP, HEADING, UNIT, TYPE or DATA (AGS4 rule 3); it is skipped.",
                    &[("line", s(no)), ("word", py::truncate(&kind, 20))],
                );
            }
        }
    }
    if unquoted > 0 {
        log.warn(
            "{n} lines have fields without double quotes (AGS4 rule 5); they are read anyway.",
            &[("n", s(unquoted))],
        );
    }
    for g in groups.values() {
        if !g.headings.is_empty() && (!g.has_unit || !g.has_type) {
            log.warn(
                "Group {group} has no UNIT or TYPE row (AGS4 rule 2b).",
                &[("group", g.name.clone())],
            );
        }
    }
    for name in ["PROJ", "TRAN", "UNIT", "TYPE"] {
        if !groups.contains_key(name) {
            log.warn(
                "Required group {group} is missing (AGS4 rules 13–17).",
                &[("group", s(name))],
            );
        }
    }
    Ok(Parsed {
        fmt: "AGS4",
        groups,
        errors: log.errors,
        warnings: log.warnings,
    })
}

fn ags3_group(name: &str) -> String {
    match name {
        "HOLE" => "LOCA".into(),
        "WSTK" => "WSTG".into(),
        other => other.into(),
    }
}

fn ags3_heading(name: &str) -> String {
    match name {
        "HOLE_ID" => "LOCA_ID".into(),
        "WSTK_DEP" => "WSTG_DPTH".into(),
        "WSTK_POST" => "WSTD_POST".into(),
        "WSTK_NMIN" => "WSTD_NMIN".into(),
        h if h.starts_with("HOLE_") => format!("LOCA_{}", &h[5..]),
        h => h.into(),
    }
}

/// AGS3: "**GROUP", then "*HEADING" fields, "<UNITS>" and data rows; "<CONT>" continues a row.
fn parse_ags3(lines: &[&str], mut log: Log) -> Result<Parsed, AgsImportError> {
    let mut groups: IndexMap<String, Group> = IndexMap::new();
    let mut current: Option<String> = None;
    let mut count = 0usize;
    for (index, raw) in lines.iter().enumerate() {
        let no = index + 1;
        let line = py::strip(raw);
        if line.is_empty() {
            continue;
        }
        let Ok(fields) = split(line) else {
            log.error(
                "Line {line} cannot be read; it is skipped.",
                &[("line", s(no))],
            );
            continue;
        };
        if fields.is_empty() {
            continue;
        }
        let head = py::strip(&fields[0]).to_string();
        if let Some(rest) = head.strip_prefix("**") {
            let name = ags3_group(py::strip(rest).trim_start_matches('?'));
            if groups.contains_key(&name) {
                log.error(
                    "Group {group} appears more than once (AGS4 rule 3); the second one is skipped.",
                    &[("group", name)],
                );
                current = None;
            } else {
                groups.insert(
                    name.clone(),
                    Group {
                        name: name.clone(),
                        line: no,
                        has_type: true,
                        ..Group::default()
                    },
                );
                current = Some(name);
            }
            continue;
        }
        let Some(group) = current.as_ref().and_then(|n| groups.get_mut(n)) else {
            continue;
        };
        if head.starts_with('*') && group.headings.is_empty() {
            group.headings = fields
                .iter()
                .map(|f| ags3_heading(py::strip(f).trim_start_matches('*').trim_start_matches('?')))
                .collect();
            continue;
        }
        if head == "<UNITS>" {
            let pairs: Vec<(String, String)> = group
                .headings
                .iter()
                .cloned()
                .zip(fields.iter().skip(1).map(|v| py::strip(v).to_string()))
                .collect();
            group.units.extend(pairs);
            group.has_unit = true;
            continue;
        }
        if head == "<CONT>" {
            let headings: Vec<String> = group.headings.iter().skip(1).cloned().collect();
            if let Some(last) = group.rows.last_mut() {
                for (h, v) in headings.into_iter().zip(fields.iter().skip(1)) {
                    if !v.is_empty() {
                        let joined = format!("{}{v}", last.get(&h).map_or("", String::as_str));
                        last.insert(h, joined);
                    }
                }
            }
            continue;
        }
        if group.headings.is_empty() {
            continue;
        }
        if fields.len() != group.headings.len() {
            log.error(
                "Line {line} ({group}): the DATA row has {n} fields and the HEADING row {m} (AGS4 rule 4); the row is skipped.",
                &[("line", s(no)), ("group", group.name.clone()), ("n", s(fields.len())),
                  ("m", s(group.headings.len()))],
            );
            continue;
        }
        count += 1;
        if count > MAX_DATA_ROWS {
            return Err(AgsImportError(
                "The file has too many data rows (at most 60 000)".into(),
            ));
        }
        let mut row: Row = group.headings.iter().cloned().zip(fields).collect();
        row.insert("_line".into(), s(no));
        group.rows.push(row);
    }
    log.warn(
        "AGS3 file: read with the AGS3 group names converted (HOLE → LOCA, WSTK → WSTG); check the result.",
        &[],
    );
    Ok(Parsed {
        fmt: "AGS3",
        groups,
        errors: log.errors,
        warnings: log.warnings,
    })
}

// --------------------------------------------------------------------------- values and units

/// `_num`: a number from text ("<5", "#3", "1,5"); `None` when empty, unreadable or not finite.
pub fn num(value: Option<&str>) -> Option<f64> {
    let text = py::strip(value.unwrap_or(""));
    let text = py::strip(text.trim_start_matches(['#', '<', '>', '~']));
    if text.is_empty() {
        return None;
    }
    parse_py_float(&text.replace(',', ".")).filter(|x| x.is_finite())
}

/// `_fmt`: at most `places` decimals, trailing zeros removed, never "-0".
pub fn fmt(value: Option<f64>, places: usize) -> String {
    let Some(x) = value else {
        return String::new();
    };
    let text = format!("{:.places$}", py_round(x, places as i32));
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    };
    if text == "-0" || text.is_empty() {
        "0".into()
    } else {
        text
    }
}

fn date(value: Option<&str>) -> String {
    let text = py::strip(value.unwrap_or(""));
    if text.is_empty() {
        return String::new();
    }
    let head = py::truncate(text, 10);
    for fmt in ["%Y-%m-%d", "%d/%m/%Y", "%Y/%m/%d"] {
        if let Some(d) = strptime(&head, fmt) {
            return ymd(d);
        }
    }
    String::new()
}

/// AGS4 DMS text ("-06:10:30.43") or decimal degrees → decimal degrees.
fn dms(value: Option<&str>) -> Option<f64> {
    let text = py::strip(value.unwrap_or(""));
    if text.is_empty() {
        return None;
    }
    if !text.contains(':') {
        return num(Some(text));
    }
    let sign = if text.starts_with('-') { -1.0 } else { 1.0 };
    let nums: Option<Vec<f64>> = text
        .trim_start_matches(['+', '-'])
        .split(':')
        .map(parse_py_float)
        .collect();
    let nums = nums?;
    let part = |i: usize| nums.get(i).copied().unwrap_or(0.0);
    let deg = nums[0] + part(1) / 60.0 + part(2) / 3600.0;
    Some(sign * deg)
}

fn unit_key(unit: &str) -> String {
    py::strip(unit)
        .to_lowercase()
        .replace(' ', "")
        .replace('³', "3")
        .replace('²', "2")
        .replace('^', "")
}

fn conversions(expected: &str) -> &'static [(&'static str, f64)] {
    match expected {
        "m" => &[("m", 1.0), ("mm", 0.001), ("cm", 0.01), ("ft", 0.3048)],
        "mm" => &[("mm", 1.0), ("m", 1000.0), ("cm", 10.0), ("in", 25.4)],
        "%" => &[("%", 1.0)],
        "Mg/m3" => &[
            ("mg/m3", 1.0),
            ("g/cm3", 1.0),
            ("g/cc", 1.0),
            ("t/m3", 1.0),
            ("g/ml", 1.0),
            ("kg/m3", 0.001),
        ],
        "m/s" => &[("m/s", 1.0), ("cm/s", 0.01), ("mm/s", 0.001)],
        "MPa" => &[
            ("mpa", 1.0),
            ("mn/m2", 1.0),
            ("n/mm2", 1.0),
            ("kpa", 0.001),
            ("kn/m2", 0.001),
        ],
        "kPa" => &[
            ("kpa", 1.0),
            ("kn/m2", 1.0),
            ("mpa", 1000.0),
            ("kg/cm2", 98.0665),
        ],
        "deg" => &[("deg", 1.0), ("degrees", 1.0), ("°", 1.0)],
        "mg/l" => &[
            ("mg/l", 1.0),
            ("ppm", 1.0),
            ("g/l", 1000.0),
            ("ug/l", 0.001),
            ("mg/kg", 1.0),
        ],
        _ => &[],
    }
}

fn conversion(expected: &str, unit: &str) -> Option<f64> {
    conversions(expected)
        .iter()
        .find(|(k, _)| *k == unit)
        .map(|(_, f)| *f)
}

/// The unit the import expects (AGS4 standard dictionary) for a heading it reads.
pub fn expected_unit(heading: &str) -> Option<&'static str> {
    const M: [&str; 15] = [
        "LOCA_GL",
        "LOCA_FDEP",
        "HDPH_TOP",
        "HDPH_BASE",
        "HDIA_DPTH",
        "CDIA_DPTH",
        "GEOL_TOP",
        "GEOL_BASE",
        "ISPT_TOP",
        "SAMP_TOP",
        "SAMP_BASE",
        "CORE_TOP",
        "CORE_BASE",
        "WSTG_DPTH",
        "WSTD_POST",
    ];
    const MM: [&str; 9] = [
        "HDIA_DIAM",
        "CDIA_DIAM",
        "ISPT_NPEN",
        "ISPT_PEN1",
        "ISPT_PEN2",
        "ISPT_PEN3",
        "ISPT_PEN4",
        "ISPT_PEN5",
        "ISPT_PEN6",
    ];
    const PCT: [&str; 13] = [
        "CORE_PREC",
        "CORE_SREC",
        "CORE_RQD",
        "LNMC_MC",
        "LLPL_LL",
        "LLPL_PL",
        "GRAG_GRAV",
        "GRAG_SAND",
        "GRAG_SILT",
        "GRAG_CLAY",
        "GRAG_FINE",
        "LDEN_MC",
        "CMPG_MCOP",
    ];
    const DENSITY: [&str; 6] = [
        "LDEN_BDEN",
        "LDEN_DDEN",
        "LPDN_PDEN",
        "CMPG_MAXD",
        "RELD_DMAX",
        "RELD_DMIN",
    ];
    if M.contains(&heading) {
        return Some("m");
    }
    if MM.contains(&heading) {
        return Some("mm");
    }
    if PCT.contains(&heading) {
        return Some("%");
    }
    if DENSITY.contains(&heading) {
        return Some("Mg/m3");
    }
    match heading {
        "PTST_K" => Some("m/s"),
        "RPLT_PLSI" | "RPLT_PLS" => Some("MPa"),
        "SHBG_PCOH" => Some("kPa"),
        "SHBG_PHI" => Some("deg"),
        _ => None,
    }
}

/// Reads values of one group with the unit conversion worked out once per heading.
struct Reader {
    factor: HashMap<String, f64>,
}

impl Reader {
    fn new(group: &Group, log: &mut Log) -> Self {
        let mut factor = HashMap::new();
        for h in &group.headings {
            let Some(expected) = expected_unit(h) else {
                continue;
            };
            let unit = group.units.get(h).cloned().unwrap_or_default();
            if unit.is_empty() || unit_key(&unit) == unit_key(expected) {
                factor.insert(h.clone(), 1.0);
                continue;
            }
            let f = match conversion(expected, &unit_key(&unit)) {
                None => {
                    log.warn(
                        "Group {group}: unit '{unit}' of {heading} is not understood; values are taken as {expected}.",
                        &[("group", group.name.clone()), ("unit", unit.clone()), ("heading", h.clone()),
                          ("expected", s(expected))],
                    );
                    1.0
                }
                Some(f) => {
                    if f != 1.0 {
                        log.warn(
                            "Group {group}: {heading} converted from {unit} to {expected}.",
                            &[
                                ("group", group.name.clone()),
                                ("heading", h.clone()),
                                ("unit", unit.clone()),
                                ("expected", s(expected)),
                            ],
                        );
                    }
                    f
                }
            };
            factor.insert(h.clone(), f);
        }
        Reader { factor }
    }

    fn num(&self, row: &Row, heading: &str) -> Option<f64> {
        let value = num(row.get(heading).map(String::as_str))?;
        Some(value * self.factor.get(heading).copied().unwrap_or(1.0))
    }
}

// --------------------------------------------------------------------------- 2. plan

/// What each group is used for (shown in the preview).
pub fn group_use(name: &str) -> Option<&'static str> {
    Some(match name {
        "PROJ" => "Project",
        "TRAN" => "Transfer details",
        "UNIT" => "Units",
        "TYPE" => "Data types",
        "ABBR" => "Abbreviations",
        "DICT" => "User-defined headings",
        "LOCA" => "Boreholes",
        "HDPH" => "Hole depths and method",
        "HDIA" => "Hole diameter",
        "CDIA" => "Casing diameter",
        "GEOL" => "Strata",
        "ISPT" => "SPT",
        "SAMP" => "Samples",
        "CORE" => "Core runs",
        "WSTG" | "WSTD" => "Groundwater",
        "LNMC" => "Water content",
        "LLPL" => "Atterberg limits",
        "GRAG" => "Grain size",
        "LDEN" => "Density",
        "LPDN" => "Specific gravity",
        "CMPG" => "Compaction",
        "SHBG" => "Direct shear",
        "PTST" => "Permeability",
        "RPLT" => "Point load",
        "RELD" => "Relative density",
        "GCHM" => "Chemistry",
        "CLSS" => "Classification (AGS3)",
        _ => return None,
    })
}

pub const LAB_GROUPS: [&str; 12] = [
    "LNMC", "LLPL", "GRAG", "LDEN", "LPDN", "CMPG", "SHBG", "PTST", "RPLT", "RELD", "GCHM", "CLSS",
];

/// The key fields of a group (AGS4 rule 10a).
fn keys(name: &str) -> Option<Vec<&'static str>> {
    const SAMPLE: [&str; 7] = [
        "LOCA_ID",
        "SAMP_TOP",
        "SAMP_REF",
        "SAMP_TYPE",
        "SAMP_ID",
        "SPEC_REF",
        "SPEC_DPTH",
    ];
    let with = |extra: &[&'static str]| SAMPLE.iter().chain(extra).copied().collect::<Vec<_>>();
    Some(match name {
        "PROJ" => vec!["PROJ_ID"],
        "LOCA" => vec!["LOCA_ID"],
        "HDPH" => vec!["LOCA_ID", "HDPH_TOP", "HDPH_BASE", "HDPH_TYPE"],
        "HDIA" => vec!["LOCA_ID", "HDIA_DPTH", "HDIA_DIAM"],
        "CDIA" => vec!["LOCA_ID", "CDIA_DPTH", "CDIA_DIAM"],
        "GEOL" => vec!["LOCA_ID", "GEOL_TOP", "GEOL_BASE"],
        "ISPT" => vec!["LOCA_ID", "ISPT_TOP"],
        "SAMP" => vec!["LOCA_ID", "SAMP_TOP", "SAMP_REF", "SAMP_TYPE", "SAMP_ID"],
        "CORE" => vec!["LOCA_ID", "CORE_TOP", "CORE_BASE"],
        "WSTG" => vec!["LOCA_ID", "WSTG_DPTH"],
        "WSTD" => vec!["LOCA_ID", "WSTG_DPTH", "WSTD_NMIN"],
        "LNMC" | "LLPL" | "GRAG" | "LDEN" | "LPDN" | "RPLT" | "RELD" | "SHBG" => with(&[]),
        "CMPG" => with(&["CMPG_TESN"]),
        "PTST" => with(&["PTST_TESN"]),
        "GCHM" => with(&["GCHM_CODE", "GCHM_METH", "GCHM_TTYP"]),
        _ => return None,
    })
}

fn method_by_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "W" => "Wash Boring + SPT",
        "RO" => "Rotary Wash + SPT",
        "AUGH" => "Hollow Stem Auger",
        "RC" => "Coring + SPT",
        "SCP" => "CPT / CPTu (Sondir)",
        "HA" => "Hand Auger",
        _ => return None,
    })
}

fn sample_type_alias(code: &str) -> &str {
    match code {
        "LB" | "CBR" => "B",
        "SPT" | "SPTL" => "SPTLS",
        "ES" => "D",
        "EW" | "WS" => "W",
        "UT100" => "UT",
        other => other,
    }
}

const REM_PARTS: [&str; 6] = [
    "USCS",
    "Average SPT N60",
    "Core size",
    "Target depth",
    "Soil",
    "Remarks",
];
const USCS_FIRST: [&str; 15] = [
    "CL", "CH", "ML", "MH", "OL", "OH", "SW", "SP", "SM", "SC", "GW", "GP", "GM", "GC", "PT",
];

/// AGS4 rule 10a: key fields present and unique; rule 10c: depth rows belong to a LOCA row.
fn check_keys(groups: &mut IndexMap<String, Group>, log: &mut Log) {
    let loca_ids: HashSet<String> = groups
        .get("LOCA")
        .map(|g| {
            g.rows
                .iter()
                .map(|r| py::strip(r.get("LOCA_ID").map_or("", String::as_str)).to_string())
                .collect()
        })
        .unwrap_or_default();
    for g in groups.values_mut() {
        let Some(keys) = keys(&g.name) else {
            continue;
        };
        if g.headings.is_empty() {
            continue;
        }
        if keys.contains(&"LOCA_ID") && !g.headings.iter().any(|h| h == "LOCA_ID") {
            log.error(
                "Group {group} has no {heading} heading (key field, AGS4 rule 10a); the group is skipped.",
                &[("group", g.name.clone()), ("heading", s("LOCA_ID"))],
            );
            g.rows.clear();
            continue;
        }
        let present: Vec<&str> = keys
            .iter()
            .copied()
            .filter(|k| g.headings.iter().any(|h| h == k))
            .collect();
        let has_loca = present.contains(&"LOCA_ID");
        let mut seen: HashMap<Vec<String>, String> = HashMap::new();
        let mut kept = Vec::new();
        let mut orphans = 0usize;
        let field =
            |row: &Row, k: &str| py::strip(row.get(k).map_or("", String::as_str)).to_string();
        for row in std::mem::take(&mut g.rows) {
            let key: Vec<String> = present.iter().map(|k| field(&row, k)).collect();
            let line = row.get("_line").cloned().unwrap_or_default();
            if has_loca && field(&row, "LOCA_ID").is_empty() {
                log.error(
                    "Line {line} ({group}): LOCA_ID is empty (AGS4 rule 10b); the row is skipped.",
                    &[("line", line), ("group", g.name.clone())],
                );
                continue;
            }
            if let Some(other) = seen.get(&key) {
                log.error(
                    "Line {line} ({group}): same key fields as line {other} (AGS4 rule 10a); the row is skipped.",
                    &[("line", line), ("group", g.name.clone()), ("other", other.clone())],
                );
                continue;
            }
            if g.name != "LOCA" && has_loca && !loca_ids.contains(&field(&row, "LOCA_ID")) {
                orphans += 1;
                continue;
            }
            seen.insert(key, line);
            kept.push(row);
        }
        if orphans > 0 {
            log.warn(
                "Group {group}: {n} rows refer to a LOCA_ID that is not in LOCA (AGS4 rule 10c); they are skipped.",
                &[("group", g.name.clone()), ("n", s(orphans))],
            );
        }
        g.rows = kept;
    }
}

fn by_loca(group: Option<&Group>) -> IndexMap<String, Vec<Row>> {
    let mut out: IndexMap<String, Vec<Row>> = IndexMap::new();
    for row in group.map(|g| g.rows.as_slice()).unwrap_or(&[]) {
        let id = py::strip(row.get("LOCA_ID").map_or("", String::as_str)).to_string();
        out.entry(id).or_default().push(row.clone());
    }
    out
}

fn get<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).map_or("", String::as_str)
}

/// `a or b or c` of texts.
fn first_of<'a>(values: &[&'a str]) -> &'a str {
    values.iter().copied().find(|v| !v.is_empty()).unwrap_or("")
}

/// LOCA_REM written by the export ("USCS: CH. Average SPT N60: 27.5. ... Remarks: ...") back into
/// log fields.
fn parse_loca_rem(text: &str) -> Vec<(&'static str, String)> {
    // finditer of (?:^|\. )(USCS|Average SPT N60|...): ; positions are byte offsets (the text is ASCII).
    let mut hits: Vec<(usize, usize, &str)> = Vec::new(); // (start, end, name)
    let part_at = |at: usize| {
        REM_PARTS
            .iter()
            .copied()
            .find(|n| text[at..].starts_with(n) && text[at + n.len()..].starts_with(": "))
    };
    let mut pos = 0;
    while pos <= text.len() {
        let mut found = None;
        if pos == 0 {
            if let Some(name) = part_at(pos) {
                found = Some((pos, pos + name.len() + 2, name));
            }
        }
        if found.is_none() && text[pos..].starts_with(". ") {
            let after = pos + 2;
            if let Some(name) = part_at(after) {
                found = Some((pos, after + name.len() + 2, name));
            }
        }
        match found {
            Some(hit) => {
                hits.push(hit);
                pos = hit.1;
            }
            None => {
                pos += text[pos..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    if hits.first().is_none_or(|h| h.0 != 0) {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![("Remarks", text.to_string())]
        };
    }
    let mut out: IndexMap<&str, String> = IndexMap::new();
    for (i, (_, end, name)) in hits.iter().enumerate() {
        let stop = hits.get(i + 1).map_or(text.len(), |h| h.0);
        out.insert(name, py::strip(&text[*end..stop]).to_string());
    }
    let part = |k: &str| out.get(k).cloned().unwrap_or_default();
    let mut fields = Vec::new();
    if !part("USCS").is_empty() {
        fields.push(("USCS_Class", part("USCS")));
    }
    if let Some(n) = num(Some(&part("Average SPT N60"))) {
        fields.push(("Avg_SPT_N60", fmt(Some(n), 6)));
    }
    let size = part("Core size")
        .split(' ')
        .next()
        .unwrap_or("")
        .to_uppercase();
    if core_size(&size).is_some() {
        fields.push(("CoreSize", size));
    }
    let target = part("Target depth");
    let target = target.strip_suffix(" m").unwrap_or(&target).to_string();
    if let Some(t) = num(Some(&target)) {
        fields.push(("TargetDepth_m", fmt(Some(t), 6)));
    }
    if !part("Soil").is_empty() {
        fields.push(("SoilDescription", part("Soil")));
    }
    if !part("Remarks").is_empty() {
        fields.push(("Remarks", part("Remarks")));
    }
    fields
}

fn is_uscs_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '/' || c == '-'
}

/// `re.search(r"USCS:\s*([A-Za-z0-9/\-]{1,20})", text)`.
fn uscs_in_remark(text: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = text[from..].find("USCS:") {
        let start = from + i + 5;
        let rest = text[start..].trim_start_matches(py::is_space);
        let code: String = rest
            .chars()
            .take_while(|c| is_uscs_char(*c))
            .take(20)
            .collect();
        if !code.is_empty() {
            return Some(code);
        }
        from = start;
    }
    None
}

/// `re.search(r"\((" + _USCS + r")\)", text)`: a USCS group in brackets, e.g. "(CL-ML)".
fn uscs_in_description(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let two = |i: usize| -> Option<String> {
        (i + 2 <= chars.len()).then(|| chars[i..i + 2].iter().collect())
    };
    for i in 0..chars.len() {
        if chars[i] != '(' {
            continue;
        }
        let Some(first) = two(i + 1).filter(|c| USCS_FIRST.contains(&c.as_str())) else {
            continue;
        };
        if matches!(chars.get(i + 3), Some('-') | Some('/')) {
            if let Some(second) = two(i + 4).filter(|c| USCS_FIRST[..14].contains(&c.as_str())) {
                if chars.get(i + 6) == Some(&')') {
                    return Some(format!("{first}{}{second}", chars[i + 3]));
                }
            }
        }
        if chars.get(i + 3) == Some(&')') {
            return Some(first);
        }
    }
    None
}

/// `re.match(r"^\s*(\d+)\s*/\s*(\d+)\s*mm", text)`: (blows, penetration).
fn reported_refusal(text: &str) -> Option<(f64, f64)> {
    let digits = |t: &str| -> (String, usize) {
        let d: String = t.chars().take_while(char::is_ascii_digit).collect();
        let n = d.len();
        (d, n)
    };
    let t = text.trim_start_matches(py::is_space);
    let (a, n) = digits(t);
    if n == 0 {
        return None;
    }
    let t = t[n..].trim_start_matches(py::is_space).strip_prefix('/')?;
    let t = t.trim_start_matches(py::is_space);
    let (b, n) = digits(t);
    if n == 0 {
        return None;
    }
    t[n..].trim_start_matches(py::is_space).strip_prefix("mm")?;
    Some((parse_py_float(&a)?, parse_py_float(&b)?))
}

/// Python's `round(x)` to an int.
fn round_int(x: f64) -> i64 {
    py_round(x, 0) as i64
}

/// One ISPT row → app SPT (seat, two 150 mm increments, test penetration); `Err(reason)` when
/// it cannot be used.
fn spt(row: &Row, rd: &Reader) -> Result<Value, &'static str> {
    let Some(depth) = rd.num(row, "ISPT_TOP") else {
        return Err("no depth");
    };
    let incs: Vec<(Option<f64>, Option<f64>)> = (1..=6)
        .map(|i| {
            (
                rd.num(row, &format!("ISPT_INC{i}")),
                rd.num(row, &format!("ISPT_PEN{i}")),
            )
        })
        .collect();
    let mut seat = num(row.get("ISPT_SEAT").map(String::as_str));
    if seat.is_none() && (incs[0].0.is_some() || incs[1].0.is_some()) {
        seat = Some(incs[0].0.unwrap_or(0.0) + incs[1].0.unwrap_or(0.0));
    }
    let test: Vec<(f64, Option<f64>)> = incs[2..]
        .iter()
        .filter_map(|(b, p)| b.map(|b| (b, *p)))
        .collect();
    let inc1: Option<f64>;
    let mut inc2: Option<f64> = None;
    let mut pen: Option<f64> = None;
    if !test.is_empty() {
        // Blows in the first 150 mm of the test drive go to increment 1, the rest to increment 2.
        let mut done = 0.0;
        let mut first = 0.0;
        for (blows, p) in test {
            let p = p.unwrap_or(75.0);
            if done < 150.0 - 1e-6 {
                first += blows;
            } else {
                inc2 = Some(inc2.unwrap_or(0.0) + blows);
            }
            done += p;
        }
        inc1 = Some(first);
        pen = (done < 300.0 - 1e-6).then_some(done);
    } else {
        let mut n_value = num(row.get("ISPT_NVAL").map(String::as_str));
        if n_value.is_none() {
            n_value = num(row.get("ISPT_MAIN").map(String::as_str));
        }
        let rep = reported_refusal(get(row, "ISPT_REP"));
        if n_value.is_none() {
            n_value = rep.map(|r| r.0);
        }
        let Some(n_value) = n_value else {
            return Err("no N value");
        };
        inc1 = Some(n_value);
        match rd.num(row, "ISPT_NPEN") {
            Some(npen) if 150.0 < npen && npen < 450.0 => pen = Some(npen - 150.0),
            _ => {
                if let Some((_, p)) = rep {
                    pen = Some(p);
                }
            }
        }
    }
    let (i1, i2, st) = (
        inc1.unwrap_or(0.0),
        inc2.unwrap_or(0.0),
        seat.unwrap_or(0.0),
    );
    if i1 + i2 > 400.0 || i1 > 200.0 || i2 > 200.0 || st > 200.0 {
        return Err("more than 200 blows");
    }
    let remarks = py::truncate(&ascii(get(row, "ISPT_REM")), 300);
    Ok(json!({
        "depth": py_round(depth, 2),
        "seat": round_int(st),
        "inc1": round_int(i1),
        "inc2": inc2.map_or(Value::Null, |x| json!(round_int(x))),
        "penetration_mm": pen.filter(|p| *p >= 1.0).map_or(Value::Null, |p| json!(round_int(p))),
        "remarks": remarks,
    }))
}

/// The values of one test, `None` when the file has none.
type LabValues = Vec<(&'static str, Option<f64>)>;

/// Results of one lab row as `[(test_type, [(name, value)])]` without empty values.
fn lab_results(
    gname: &str,
    row: &Row,
    rd: &Reader,
) -> Vec<(&'static str, Vec<(&'static str, f64)>)> {
    let n = |h: &str| rd.num(row, h);
    let raw = |h: &str| num(row.get(h).map(String::as_str));
    let gamma = |x: Option<f64>| x.filter(|v| *v != 0.0).map(|v| py_round(v * 9.81, 2));
    let mut out: Vec<(&'static str, LabValues)> = Vec::new();
    match gname {
        "LNMC" => out.push(("moisture", vec![("w", n("LNMC_MC"))])),
        "LLPL" => {
            let (ll, pl) = (n("LLPL_LL"), n("LLPL_PL"));
            let mut pi = raw("LLPL_PI");
            if let (None, Some(l), Some(p)) = (pi, ll, pl) {
                pi = Some(py_round(l - p, 2));
            }
            out.push(("atterberg", vec![("ll", ll), ("pl", pl), ("pi", pi)]));
        }
        "GRAG" => out.push((
            "grain_size",
            vec![
                ("gravel", n("GRAG_GRAV")),
                ("sand", n("GRAG_SAND")),
                ("silt", n("GRAG_SILT")),
                ("clay", n("GRAG_CLAY")),
                ("fines", n("GRAG_FINE")),
                ("cu", raw("GRAG_UC")),
                ("cc", raw("GRAG_CC")),
            ],
        )),
        "LDEN" => {
            let (bden, dden, mc) = (n("LDEN_BDEN"), n("LDEN_DDEN"), n("LDEN_MC"));
            let res = vec![("gamma_bulk", gamma(bden)), ("gamma_dry", gamma(dden))];
            if mc.is_some() {
                let mut all = vec![("w", mc)];
                all.extend(res);
                out.push(("moisture", all));
            } else {
                out.push(("density", res));
            }
        }
        "LPDN" => out.push(("specific_gravity", vec![("gs", n("LPDN_PDEN"))])),
        "CMPG" => out.push((
            "compaction",
            vec![("mdd", n("CMPG_MAXD")), ("omc", n("CMPG_MCOP"))],
        )),
        "SHBG" => out.push((
            "direct_shear",
            vec![("c", n("SHBG_PCOH")), ("phi", n("SHBG_PHI"))],
        )),
        "PTST" => {
            let k = n("PTST_K").and_then(|k| format!("{:.3e}", k * 100.0).parse::<f64>().ok());
            out.push(("permeability_lab", vec![("k", k), ("e", raw("PTST_VOID"))]));
        }
        "RPLT" => out.push(("point_load", vec![("is50", n("RPLT_PLSI"))])),
        "RELD" => out.push((
            "relative_density",
            vec![("rho_max", n("RELD_DMAX")), ("rho_min", n("RELD_DMIN"))],
        )),
        "CLSS" => {
            let (mc, ll, pl) = (raw("CLSS_NMC"), raw("CLSS_LL"), raw("CLSS_PL"));
            let (bden, dden, pd) = (raw("CLSS_BDEN"), raw("CLSS_DDEN"), raw("CLSS_PD"));
            if mc.is_some() || bden.is_some() {
                out.push((
                    "moisture",
                    vec![
                        ("w", mc),
                        ("gamma_bulk", gamma(bden)),
                        ("gamma_dry", gamma(dden)),
                    ],
                ));
            }
            if let Some(l) = ll {
                out.push((
                    "atterberg",
                    vec![
                        ("ll", ll),
                        ("pl", pl),
                        ("pi", pl.map(|p| py_round(l - p, 2))),
                    ],
                ));
            }
            if pd.is_some() {
                out.push(("specific_gravity", vec![("gs", pd)]));
            }
        }
        "GCHM" => {
            let code = first_of(&[get(row, "GCHM_CODE"), get(row, "GCHM_NAME")])
                .to_uppercase()
                .replace(' ', "");
            let unit = unit_key(get(row, "GCHM_UNIT"));
            let value = raw("GCHM_RESL");
            let water = get(row, "SAMP_TYPE").to_uppercase() == "W"
                || ["mg/l", "g/l", "ug/l"].contains(&unit.as_str());
            let mg_l = conversion("mg/l", &unit).unwrap_or(1.0);
            let mut chem: Vec<(&'static str, Option<f64>)> = Vec::new();
            if let Some(v) = value {
                if code.starts_with("PH") {
                    chem.push((if water { "ph_water" } else { "ph_soil" }, Some(v)));
                } else if code.contains("SO4") || code.contains("SULPH") || code.contains("SULF") {
                    if water {
                        chem.push(("so4_water", Some(v * mg_l)));
                    } else if unit == "%" {
                        chem.push(("so4_soil", Some(v)));
                    } else if unit == "mg/kg" || unit == "ppm" {
                        chem.push(("so4_soil", Some(v / 10000.0)));
                    } else if unit == "g/l" {
                        // 2:1 water:soil extract, g/L → % (BRE SD1 convention)
                        chem.push(("so4_soil", Some(v / 10.0)));
                    }
                } else if ["CL", "CL-", "CHLORIDE"].contains(&code.as_str())
                    || code.starts_with("CL_")
                    || code.contains("CHLORIDE")
                {
                    let factor = if water {
                        mg_l
                    } else if unit == "%" {
                        10000.0
                    } else {
                        1.0
                    };
                    chem.push((if water { "cl_water" } else { "cl_soil" }, Some(v * factor)));
                } else if code.contains("LOI") || code.contains("ORG") {
                    chem.push(("organic", Some(v)));
                } else if code.contains("RES") {
                    let ohm_m = ["ohmm", "ohm.m", "ω·m", "ωm"].contains(&unit.as_str());
                    chem.push(("resistivity", Some(v * if ohm_m { 100.0 } else { 1.0 })));
                }
            }
            if !chem.is_empty() {
                out.push(("chemistry", chem));
            }
        }
        _ => {}
    }
    out.into_iter()
        .filter(|(_, r)| r.iter().any(|(_, v)| v.is_some()))
        .map(|(t, r)| {
            (
                t,
                r.into_iter()
                    .filter_map(|(k, v)| v.map(|v| (k, v)))
                    .collect(),
            )
        })
        .collect()
}

/// Keeps the values the result fields accept: (kept, number dropped).
fn bound_results(test_type: &str, results: &[(&'static str, f64)]) -> (Map<String, Value>, usize) {
    let spec = sheets::lab_results().get(test_type);
    let mut kept = Map::new();
    let mut dropped = 0;
    for (name, value) in results {
        let Some(f) = spec.and_then(|fields| {
            fields
                .iter()
                .find(|f| f.get("name").and_then(Value::as_str) == Some(name))
        }) else {
            continue;
        };
        let kind = f.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "number" || kind == "int" {
            let min = f.get("min").and_then(Value::as_f64);
            let max = f.get("max").and_then(Value::as_f64);
            if min.is_some_and(|m| *value < m) || max.is_some_and(|m| *value > m) {
                dropped += 1;
                continue;
            }
            let v = if kind == "int" {
                json!(round_int(*value))
            } else {
                json!(py_round(*value, 6))
            };
            kept.insert(name.to_string(), v);
        } else {
            kept.insert(name.to_string(), json!(value));
        }
    }
    (kept, dropped)
}

fn sample_ref(row: &Row) -> String {
    let mut reference = ascii(get(row, "SAMP_REF"));
    if reference.is_empty() {
        reference = ascii(get(row, "SAMP_ID"));
    }
    if reference.is_empty() {
        let top = num(row.get("SAMP_TOP").map(String::as_str));
        let kind = ascii(get(row, "SAMP_TYPE"));
        reference = format!(
            "{}@{}",
            if kind.is_empty() { "S" } else { &kind },
            fmt(top, 2)
        );
    }
    py::truncate(&reference, 40)
}

/// `round(x, 2)` as a hashable key (0.0 and -0.0 are one key, like in Python).
fn depth_key(x: f64) -> u64 {
    let r = py_round(x, 2);
    if r == 0.0 {
        0.0f64.to_bits()
    } else {
        r.to_bits()
    }
}

type LabKey = (String, String, u64, String);

fn lab_key(borehole: &str, reference: &str, top: Option<f64>, test_type: &str) -> LabKey {
    (
        py::strip(borehole).to_lowercase(),
        py::strip(reference).to_uppercase(),
        depth_key(top.unwrap_or(0.0)),
        test_type.to_string(),
    )
}

/// One laboratory result of the plan (one record per sample and test).
#[derive(Debug, Clone)]
pub struct LabEntry {
    pub sample_ref: String,
    pub depth_top: f64,
    pub depth_base: Option<f64>,
    pub test_type: String,
    pub results: Map<String, Value>,
    pub standard: String,
    pub action: String,
    pub record_id: Option<Value>,
}

impl LabEntry {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("sample_ref".into(), json!(self.sample_ref));
        out.insert("depth_top".into(), json!(self.depth_top));
        out.insert(
            "depth_base".into(),
            self.depth_base.map_or(Value::Null, |b| json!(b)),
        );
        out.insert("test_type".into(), json!(self.test_type));
        out.insert("results".into(), Value::Object(self.results.clone()));
        out.insert("standard".into(), json!(self.standard));
        out.insert("action".into(), json!(self.action));
        if let Some(id) = &self.record_id {
            out.insert("record_id".into(), id.clone());
        }
        Value::Object(out)
    }
}

/// One borehole of the plan.
#[derive(Debug, Clone)]
pub struct BoreholePlan {
    pub id: String,
    pub messages: Vec<Value>,
    pub groundwater: Option<f64>,
    pub status: String,
    pub action: String,
    pub existing_id: Option<String>,
    pub report: Option<Record>,
    /// `{"layers", "spt", "samples", "core"}` as built from the file (checked, not yet stored).
    pub depth: Map<String, Value>,
    /// The depth lists the file holds (they replace the stored ones on overwrite).
    pub replace: Vec<String>,
    pub lab: Vec<LabEntry>,
}

impl BoreholePlan {
    fn count(&self, key: &str) -> usize {
        self.depth
            .get(key)
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }

    /// The full plan entry (as `build_plan` returns it).
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id, "messages": self.messages, "groundwater": self.groundwater,
            "status": self.status, "action": self.action, "existing_id": self.existing_id,
            "report": self.report, "depth": self.depth, "replace": self.replace,
            "layers": self.count("layers"), "spt": self.count("spt"), "samples": self.count("samples"),
            "core": self.count("core"), "lab": self.lab.iter().map(LabEntry::to_value).collect::<Vec<_>>(),
        })
    }
}

/// What an import would do.
#[derive(Debug, Clone)]
pub struct Plan {
    pub format: &'static str,
    pub edition: String,
    pub producer: String,
    pub project_file: String,
    pub project_used: String,
    pub groups: Vec<Value>,
    pub errors: Vec<Value>,
    pub warnings: Vec<Value>,
    pub boreholes: Vec<BoreholePlan>,
    pub totals: Map<String, Value>,
    pub can_import: bool,
}

impl Plan {
    fn head(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("format".into(), json!(self.format));
        out.insert("edition".into(), json!(self.edition));
        out.insert("producer".into(), json!(self.producer));
        out.insert(
            "project".into(),
            json!({"file": self.project_file, "used": self.project_used}),
        );
        out.insert("groups".into(), json!(self.groups));
        out.insert("errors".into(), json!(self.errors));
        out.insert("warnings".into(), json!(self.warnings));
        out
    }

    /// The full plan (`build_plan`'s dict).
    pub fn to_value(&self) -> Value {
        let mut out = self.head();
        out.insert(
            "boreholes".into(),
            Value::Array(self.boreholes.iter().map(BoreholePlan::to_value).collect()),
        );
        out.insert("totals".into(), Value::Object(self.totals.clone()));
        out.insert("can_import".into(), json!(self.can_import));
        Value::Object(out)
    }
}

/// The preview for the browser: counts and messages, not the full rows (`public_plan`).
pub fn public_plan(plan: &Plan) -> Value {
    let mut out = plan.head();
    out.insert("totals".into(), Value::Object(plan.totals.clone()));
    out.insert("can_import".into(), json!(plan.can_import));
    let boreholes: Vec<Value> = plan
        .boreholes
        .iter()
        .map(|b| {
            json!({
                "id": b.id, "status": b.status, "action": b.action, "messages": b.messages,
                "layers": b.count("layers"), "spt": b.count("spt"), "samples": b.count("samples"),
                "core": b.count("core"), "groundwater": b.groundwater,
                "lab": b.lab.iter().filter(|e| e.action != "skip").count(),
                "lab_total": b.lab.len(),
            })
        })
        .collect();
    out.insert("boreholes".into(), Value::Array(boreholes));
    Value::Object(out)
}

/// The signed-in user of an import: (role, email).
#[derive(Debug, Clone, Default)]
pub struct Importer {
    pub role: String,
    pub email: String,
}

/// Checks the file and works out what an import would create, update or skip.
pub fn build_plan(
    parsed: Parsed,
    project_name: &str,
    include_lab: bool,
    on_duplicate: &str,
    user: Option<&Importer>,
) -> AppResult<Plan> {
    let mut log = Log {
        errors: parsed.errors,
        warnings: parsed.warnings,
        dropped: 0,
    };
    let mut groups = parsed.groups;
    if groups.get("LOCA").is_none_or(|g| g.rows.is_empty()) {
        log.error(
            "The file has no LOCA group with boreholes; nothing can be imported.",
            &[],
        );
    }
    check_keys(&mut groups, &mut log);
    let readers: IndexMap<String, Reader> = groups
        .iter()
        .map(|(name, g)| (name.clone(), Reader::new(g, &mut log)))
        .collect();
    let abbr: HashMap<(String, String), String> = groups
        .get("ABBR")
        .map(|g| {
            g.rows
                .iter()
                .map(|r| {
                    (
                        (s(get(r, "ABBR_HDNG")), s(get(r, "ABBR_CODE"))),
                        s(get(r, "ABBR_DESC")),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let empty_row = Row::new();
    let proj = groups
        .get("PROJ")
        .and_then(|g| g.rows.first())
        .unwrap_or(&empty_row)
        .clone();
    let tran = groups
        .get("TRAN")
        .and_then(|g| g.rows.first())
        .unwrap_or(&empty_row)
        .clone();
    let file_project =
        py::strip(first_of(&[get(&proj, "PROJ_NAME"), get(&proj, "PROJ_ID")])).to_string();
    let mut project = py::strip(project_name).to_string();
    if project.is_empty() {
        project = file_project.clone();
    }
    if project.is_empty() {
        project = "Imported project".into();
        log.warn(
            "The file names no project (PROJ_NAME); the boreholes go to 'Imported project'. Enter a project name to change it.",
            &[],
        );
    }
    for (name, g) in &groups {
        if group_use(name).is_none() {
            log.warn(
                "Group {group} is not imported ({n} rows).",
                &[("group", name.clone()), ("n", s(g.rows.len()))],
            );
        }
    }
    let by: HashMap<&str, IndexMap<String, Vec<Row>>> = [
        "HDPH", "HDIA", "CDIA", "GEOL", "ISPT", "SAMP", "CORE", "WSTG", "WSTD",
    ]
    .into_iter()
    .map(|name| (name, by_loca(groups.get(name))))
    .collect();
    let lab_by: Vec<(&str, IndexMap<String, Vec<Row>>)> = if include_lab {
        LAB_GROUPS
            .iter()
            .map(|name| (*name, by_loca(groups.get(*name))))
            .collect()
    } else {
        Vec::new()
    };
    let none: Vec<Row> = Vec::new();
    let rows_of = |name: &str, lid: &str| -> Vec<Row> {
        by.get(name)
            .and_then(|m| m.get(lid))
            .cloned()
            .unwrap_or_default()
    };
    let mut samp_depth: HashMap<(String, String), Option<f64>> = HashMap::new();
    if let (Some(g), Some(rd)) = (groups.get("SAMP"), readers.get("SAMP")) {
        for row in &g.rows {
            let key = (
                py::strip(get(row, "LOCA_ID")).to_string(),
                sample_ref(row).to_uppercase(),
            );
            samp_depth.insert(key, rd.num(row, "SAMP_BASE"));
        }
    }

    let role = user
        .map(|u| u.role.clone())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "general".into());
    let email = user.map(|u| u.email.to_lowercase()).unwrap_or_default();
    let mut existing_tests: HashMap<LabKey, Record> = HashMap::new();
    if include_lab && !lab_by.is_empty() {
        for rec in records::list_records("lab_tests")? {
            let key = lab_key(
                &py::str_or_empty(rec.get("borehole_id")),
                &py::str_or_empty(rec.get("sample_ref")),
                num(Some(&py::str_or_empty(rec.get("depth_top")))),
                &py::str_or_empty(rec.get("test_type")),
            );
            existing_tests.insert(key, rec);
        }
    }
    let lab_entity = entities::get("lab_tests")
        .ok_or_else(|| AppError::internal("lab_tests entity is missing"))?;

    let mut boreholes: Vec<BoreholePlan> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let loca_rows = groups
        .get("LOCA")
        .map(|g| g.rows.clone())
        .unwrap_or_default();
    let reader = |name: &str| readers.get(name);
    for loca in &loca_rows {
        let lid = py::strip(get(loca, "LOCA_ID")).to_string();
        let mut messages: Vec<Value> = Vec::new();
        if !seen_ids.insert(lid.to_lowercase()) {
            continue;
        }
        let rd = reader("LOCA").ok_or_else(|| AppError::internal("LOCA reader"))?;
        let mut hdph = rows_of("HDPH", &lid);
        if let Some(r) = reader("HDPH") {
            let key = |row: &Row| r.num(row, "HDPH_TOP").filter(|x| *x != 0.0).unwrap_or(0.0);
            hdph.sort_by(|a, b| {
                key(a)
                    .partial_cmp(&key(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        let h0 = hdph.first().cloned().unwrap_or_default();
        let mut report: Vec<(&str, String)> = vec![
            ("BoreholeID", lid.clone()),
            ("ProjectName", project.clone()),
        ];
        let rem_text = if get(loca, "LOCA_REM").is_empty() {
            String::new()
        } else {
            ascii(get(loca, "LOCA_REM"))
        };
        report.extend(parse_loca_rem(&rem_text));
        let site =
            first_of(&[get(loca, "LOCA_LOCA"), get(&proj, "PROJ_LOC"), &project]).to_string();
        report.push(("SiteName", py::truncate(py::strip(&site), 200)));
        let (lat, lon) = (
            dms(loca.get("LOCA_LAT").map(String::as_str)),
            dms(loca.get("LOCA_LON").map(String::as_str)),
        );
        report.push(("Latitude", lat.map_or(String::new(), |v| fmt(Some(v), 6))));
        report.push(("Longitude", lon.map_or(String::new(), |v| fmt(Some(v), 6))));
        report.push(("GroundElevation_mRL", fmt(rd.num(loca, "LOCA_GL"), 3)));
        let mut start = date(loca.get("LOCA_STAR").map(String::as_str));
        if start.is_empty() {
            start = date(h0.get("HDPH_STAR").map(String::as_str));
        }
        if start.is_empty() {
            start = date(tran.get("TRAN_DATE").map(String::as_str));
            if start.is_empty() {
                start = config::local_today().format("%Y-%m-%d").to_string();
            }
            messages.push(msg(
                "No start date (LOCA_STAR); {date} is used.",
                &[("date", start.clone())],
            ));
        }
        let mut end = date(loca.get("LOCA_ENDD").map(String::as_str));
        if end.is_empty() {
            end = hdph
                .iter()
                .map(|r| date(r.get("HDPH_ENDD").map(String::as_str)))
                .max()
                .unwrap_or_default();
        }
        if end.is_empty() {
            end = start.clone();
        }
        report.push(("StartDate", start));
        report.push(("EndDate", end));
        let mut method = py::strip(get(&h0, "HDPH_METH")).to_string();
        if method.is_empty() {
            let code = py::strip(first_of(&[get(&h0, "HDPH_TYPE"), get(loca, "LOCA_TYPE")]))
                .to_uppercase();
            method = method_by_code(&code)
                .map(str::to_string)
                .or_else(|| {
                    abbr.get(&("LOCA_TYPE".to_string(), code.clone()))
                        .filter(|d| !d.is_empty())
                        .cloned()
                })
                .or_else(|| {
                    abbr.get(&("HDPH_TYPE".to_string(), code.clone()))
                        .filter(|d| !d.is_empty())
                        .cloned()
                })
                .unwrap_or(code);
        }
        if method.is_empty() {
            method = "Not recorded".into();
            messages.push(msg(
                "No drilling method in the file; 'Not recorded' is used.",
                &[],
            ));
        }
        report.push(("DrillingMethod", py::truncate(&method, 100)));
        report.push((
            "DrillRig",
            py::truncate(py::strip(get(&h0, "HDPH_EXC")), 100),
        ));
        let size = py::strip(get(&h0, "HDPH_BTYP"))
            .split(' ')
            .next()
            .unwrap_or("")
            .to_uppercase();
        if core_size(&size).is_some() {
            report.push(("CoreSize", size));
        }
        report.push((
            "LoggingGeologist",
            py::truncate(py::strip(get(&h0, "HDPH_LOG")), 200),
        ));
        let mut contractor =
            py::strip(first_of(&[get(&h0, "HDPH_CONT"), get(&proj, "PROJ_CONT")])).to_string();
        if contractor.is_empty() {
            contractor = "Not recorded".into();
            messages.push(msg(
                "No contractor (HDPH_CONT or PROJ_CONT); 'Not recorded' is used.",
                &[],
            ));
        }
        report.push(("Contractor", py::truncate(&contractor, 200)));
        let mut final_depth = rd.num(loca, "LOCA_FDEP");
        if final_depth.is_none() {
            let mut known = Vec::new();
            for (g, h) in [
                ("HDPH", "HDPH_BASE"),
                ("GEOL", "GEOL_BASE"),
                ("CORE", "CORE_BASE"),
            ] {
                if let Some(r) = reader(g) {
                    known.extend(rows_of(g, &lid).iter().filter_map(|row| r.num(row, h)));
                }
            }
            final_depth = known.into_iter().reduce(f64::max);
            if final_depth.is_some() {
                messages.push(msg(
                    "No final depth (LOCA_FDEP); the deepest stratum or hole depth is used.",
                    &[],
                ));
            }
        }
        report.push((
            "FinalDepth_m",
            final_depth.map_or(String::new(), |f| fmt(Some(f), 2)),
        ));
        let last_by = |g: &str, depth_heading: &str| -> Option<Row> {
            let r = reader(g)?;
            let mut rows = rows_of(g, &lid);
            let key = |row: &Row| {
                r.num(row, depth_heading)
                    .filter(|x| *x != 0.0)
                    .unwrap_or(0.0)
            };
            rows.sort_by(|a, b| {
                key(a)
                    .partial_cmp(&key(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            rows.pop()
        };
        if let Some(last) = last_by("HDIA", "HDIA_DPTH") {
            if !get(&last, "HDIA_REM").starts_with("Nominal") {
                let d = reader("HDIA").and_then(|r| r.num(&last, "HDIA_DIAM"));
                report.push(("BoreholeDiameter_mm", fmt(d, 1)));
            }
        }
        if let Some(last) = last_by("CDIA", "CDIA_DPTH") {
            let d = reader("CDIA").and_then(|r| r.num(&last, "CDIA_DIAM"));
            report.push(("CasingInstalled_mm", fmt(d, 1)));
        }
        let strikes: Vec<Option<f64>> = match reader("WSTG") {
            Some(r) => rows_of("WSTG", &lid)
                .iter()
                .map(|row| {
                    r.num(row, "WSTD_POST")
                        .filter(|x| *x != 0.0)
                        .or_else(|| r.num(row, "WSTG_DPTH"))
                })
                .collect(),
            None => Vec::new(),
        };
        let rest: Vec<Option<f64>> = match reader("WSTD") {
            Some(r) => rows_of("WSTD", &lid)
                .iter()
                .map(|row| r.num(row, "WSTD_POST"))
                .collect(),
            None => Vec::new(),
        };
        let levels: Vec<f64> = (if rest.is_empty() { &strikes } else { &rest })
            .iter()
            .flatten()
            .copied()
            .collect();
        let lowest = levels.iter().copied().reduce(f64::min);
        report.push((
            "GroundwaterEncountered",
            if !levels.is_empty() || !strikes.is_empty() {
                "True".into()
            } else {
                "False".into()
            },
        ));
        report.push((
            "GroundwaterDepth_m",
            lowest.map_or(String::new(), |l| fmt(Some(l), 2)),
        ));
        let mut report_map = Map::new();
        for (k, v) in report {
            report_map.insert(k.to_string(), Value::String(v));
        }
        let clean_report = match validate_report(&report_map, false) {
            Ok(r) => Some(r),
            Err(errs) => {
                messages.push(msg("Log refused: {why}", &[("why", errs.first_error())]));
                None
            }
        };

        // Depth data
        let mut layers = Vec::new();
        if let Some(g_r) = reader("GEOL") {
            for row in rows_of("GEOL", &lid) {
                let (Some(top), Some(base)) =
                    (g_r.num(&row, "GEOL_TOP"), g_r.num(&row, "GEOL_BASE"))
                else {
                    messages.push(msg(
                        "Line {line} (GEOL): stratum without top or base; skipped.",
                        &[("line", s(get(&row, "_line")))],
                    ));
                    continue;
                };
                let uscs = uscs_in_remark(get(&row, "GEOL_REM"))
                    .or_else(|| uscs_in_description(get(&row, "GEOL_DESC")));
                layers.push(json!({"top": top, "base": base, "uscs": uscs.map_or(String::new(), |u| u.to_uppercase()),
                                   "description": py::truncate(py::strip(get(&row, "GEOL_DESC")), 1000)}));
            }
        }
        let mut tests = Vec::new();
        if let Some(s_r) = reader("ISPT") {
            let mut n_only = 0;
            for row in rows_of("ISPT", &lid) {
                match spt(&row, s_r) {
                    Err(why) => messages.push(msg(
                        "Line {line} (ISPT): SPT skipped ({why}).",
                        &[("line", s(get(&row, "_line"))), ("why", s(why))],
                    )),
                    Ok(test) => {
                        if test["inc2"].is_null() && test["penetration_mm"].is_null() {
                            n_only += 1;
                        }
                        tests.push(test);
                    }
                }
            }
            if n_only > 0 {
                messages.push(msg(
                    "{n} SPT tests give only N (no increments); N is kept as the first increment.",
                    &[("n", s(n_only))],
                ));
            }
        }
        let mut samples = Vec::new();
        if let Some(sm_r) = reader("SAMP") {
            let mut refs: HashSet<String> = HashSet::new();
            let mut skipped_types: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            for row in rows_of("SAMP", &lid) {
                let top = sm_r.num(&row, "SAMP_TOP");
                let code = py::strip(get(&row, "SAMP_TYPE")).to_uppercase();
                let code = sample_type_alias(&code).to_string();
                let Some(top) = top.filter(|_| details::is_sample_type(&code)) else {
                    skipped_types.insert(if code.is_empty() { "?".into() } else { code });
                    continue;
                };
                let mut reference = py::truncate(&ascii(get(&row, "SAMP_REF")), 20);
                let base = sm_r.num(&row, "SAMP_BASE");
                if !reference.is_empty() && refs.contains(&reference.to_uppercase()) {
                    reference = py::truncate(
                        &format!("{}-{}", py::truncate(&reference, 14), fmt(Some(top), 2)),
                        20,
                    );
                }
                if !reference.is_empty() {
                    refs.insert(reference.to_uppercase());
                }
                samples.push(json!({"top": top, "base": base.filter(|b| *b > top), "type": code, "ref": reference,
                                    "remarks": py::truncate(&ascii(get(&row, "SAMP_REM")), 300)}));
            }
            if !skipped_types.is_empty() {
                messages.push(msg(
                    "Samples of type {types} are not imported (the app keeps the AGS4 types U, UT, TW, P, D, B, SPTLS, C, W).",
                    &[("types", skipped_types.into_iter().collect::<Vec<_>>().join(", "))],
                ));
            }
        }
        let mut core = Vec::new();
        if let Some(c_r) = reader("CORE") {
            for row in rows_of("CORE", &lid) {
                let (Some(top), Some(base)) =
                    (c_r.num(&row, "CORE_TOP"), c_r.num(&row, "CORE_BASE"))
                else {
                    continue;
                };
                core.push(json!({"top": top, "base": base, "tcr": c_r.num(&row, "CORE_PREC"),
                                 "scr": c_r.num(&row, "CORE_SREC"), "rqd": c_r.num(&row, "CORE_RQD"),
                                 "remarks": py::truncate(&ascii(get(&row, "CORE_REM")), 300)}));
            }
        }
        let mut depth = Map::new();
        depth.insert("layers".into(), Value::Array(layers));
        depth.insert("spt".into(), Value::Array(tests));
        depth.insert("samples".into(), Value::Array(samples));
        depth.insert("core".into(), Value::Array(core));
        let mut replace: Vec<String> = [
            ("layers", "GEOL"),
            ("spt", "ISPT"),
            ("samples", "SAMP"),
            ("core", "CORE"),
        ]
        .iter()
        .filter(|(_, g)| groups.contains_key(*g))
        .map(|(k, _)| k.to_string())
        .collect();
        replace.sort();
        let depth_ok = match details::details_in(&depth) {
            Ok(_) => true,
            Err(errs) => {
                messages.push(msg(
                    "Depth data refused: {why}",
                    &[("why", errs.first_error())],
                ));
                false
            }
        };

        // Laboratory results, one record per sample and test.
        struct Building {
            entry: LabEntry,
            values: IndexMap<String, Vec<Value>>,
        }
        let mut lab: IndexMap<(String, u64, String), Building> = IndexMap::new();
        let mut dropped = 0;
        for (gname, rows_by) in &lab_by {
            let Some(rd_lab) = reader(gname) else {
                continue;
            };
            for row in rows_by.get(&lid).unwrap_or(&none) {
                let reference = sample_ref(row);
                let Some(top) = num(row.get("SAMP_TOP").map(String::as_str)) else {
                    continue;
                };
                for (test_type, res) in lab_results(gname, row, rd_lab) {
                    let (kept, lost) = bound_results(test_type, &res);
                    dropped += lost;
                    if kept.is_empty() {
                        continue;
                    }
                    let key = (
                        reference.to_uppercase(),
                        depth_key(top),
                        test_type.to_string(),
                    );
                    let building = lab.entry(key).or_insert_with(|| Building {
                        entry: LabEntry {
                            sample_ref: reference.clone(),
                            depth_top: py_round(top, 2),
                            depth_base: samp_depth
                                .get(&(lid.clone(), reference.to_uppercase()))
                                .copied()
                                .flatten(),
                            test_type: test_type.to_string(),
                            results: Map::new(),
                            standard: String::new(),
                            action: String::new(),
                            record_id: None,
                        },
                        values: IndexMap::new(),
                    });
                    for (name, value) in kept {
                        building.values.entry(name).or_default().push(value);
                    }
                    let meth = py::strip(get(row, &format!("{gname}_METH"))).to_string();
                    if !meth.is_empty() && building.entry.standard.is_empty() {
                        building.entry.standard = py::truncate(&meth, 300);
                    }
                }
            }
        }
        let mut lab_entries: Vec<LabEntry> = Vec::new();
        for (_, Building { mut entry, values }) in lab {
            for (name, vals) in values {
                let nums: Vec<f64> = vals.iter().filter_map(Value::as_f64).collect();
                let value = if nums.len() == vals.len() && nums.len() > 1 {
                    json!(py_round(py_sum(&nums) / nums.len() as f64, 4))
                } else {
                    vals.last().cloned().unwrap_or(Value::Null)
                };
                entry.results.insert(name, value);
            }
            lab_entries.push(entry);
        }
        if dropped > 0 {
            messages.push(msg(
                "{n} laboratory values outside the accepted range were left out.",
                &[("n", s(dropped))],
            ));
        }

        let exists = storage::get_report(&lid)?;
        let existing_id = exists
            .as_ref()
            .map(|r| py::str_or_empty(r.get("BoreholeID")));
        let can_edit = exists.as_ref().is_some_and(|r| {
            role == "admin"
                || role == "manager"
                || py::strip(&py::str_or_empty(r.get("SubmittedBy"))).to_lowercase() == email
        });
        let action = if clean_report.is_none() || !depth_ok || final_depth.is_none() {
            if final_depth.is_none() {
                messages.push(msg("No final depth in the file (LOCA_FDEP).", &[]));
            }
            "error"
        } else if exists.is_none() {
            "create"
        } else if on_duplicate == "overwrite" && can_edit {
            "overwrite"
        } else {
            if on_duplicate == "overwrite" && !can_edit {
                messages.push(msg(
                    "Only the person who submitted this log, a manager or an admin can overwrite it.",
                    &[],
                ));
            }
            "skip"
        };
        for entry in &mut lab_entries {
            let target = existing_id.clone().unwrap_or_else(|| lid.clone());
            let prev = existing_tests.get(&lab_key(
                &target,
                &entry.sample_ref,
                Some(entry.depth_top),
                &entry.test_type,
            ));
            match prev {
                None => {
                    entry.action = if ["create", "overwrite", "skip"].contains(&action)
                        && records::can_write(lab_entity, &role, None, &email)
                    {
                        "create".into()
                    } else {
                        "skip".into()
                    };
                }
                Some(prev)
                    if on_duplicate == "overwrite"
                        && records::can_write(lab_entity, &role, Some(prev), &email) =>
                {
                    entry.action = "overwrite".into();
                    entry.record_id = Some(prev.get("id").cloned().unwrap_or(Value::Null));
                }
                Some(_) => entry.action = "skip".into(),
            }
            if action == "error" {
                entry.action = "skip".into();
            }
        }
        let status = if action == "error" {
            "error"
        } else if exists.is_some() {
            "exists"
        } else {
            "new"
        };
        boreholes.push(BoreholePlan {
            id: lid,
            messages,
            groundwater: lowest,
            status: status.into(),
            action: action.into(),
            existing_id,
            report: clean_report,
            depth,
            replace,
            lab: lab_entries,
        });
    }

    let used: Vec<Value> = groups
        .iter()
        .map(|(name, g)| {
            let mut use_ = group_use(name).unwrap_or("Not imported");
            if LAB_GROUPS.contains(&name.as_str()) && !include_lab {
                use_ = "Not imported";
            }
            json!({"group": name, "rows": g.rows.len(), "use": use_})
        })
        .collect();
    let mut totals = Map::new();
    for a in ["create", "overwrite", "skip", "error"] {
        totals.insert(
            a.into(),
            json!(boreholes.iter().filter(|b| b.action == a).count()),
        );
    }
    let lab_count = |a: &str| {
        boreholes
            .iter()
            .flat_map(|b| &b.lab)
            .filter(|e| e.action == a)
            .count()
    };
    totals.insert("lab_create".into(), json!(lab_count("create")));
    totals.insert("lab_overwrite".into(), json!(lab_count("overwrite")));
    if log.dropped > 0 {
        log.warnings.push(msg(
            "{n} more messages are not shown.",
            &[("n", s(log.dropped))],
        ));
    }
    let can_import = ["create", "overwrite", "lab_create", "lab_overwrite"]
        .iter()
        .any(|k| totals[*k].as_u64().unwrap_or(0) > 0);
    Ok(Plan {
        format: parsed.fmt,
        edition: py::strip(get(&tran, "TRAN_AGS")).to_string(),
        producer: py::strip(get(&tran, "TRAN_PROD")).to_string(),
        project_file: file_project,
        project_used: project,
        groups: used,
        errors: log.errors,
        warnings: log.warnings,
        boreholes,
        totals,
        can_import,
    })
}

// --------------------------------------------------------------------------- 3. apply

/// Why one borehole could not be stored (`Problem`, reported) or a failure of the server.
enum StoreFail {
    Problem(String),
    App(AppError),
}

impl From<docstore::StoreError> for StoreFail {
    fn from(err: docstore::StoreError) -> Self {
        StoreFail::App(err.into())
    }
}

impl From<AppError> for StoreFail {
    fn from(err: AppError) -> Self {
        match err {
            AppError::Conflict(message) => StoreFail::Problem(message),
            other => StoreFail::App(other),
        }
    }
}

fn store_borehole(bh: &BoreholePlan, action: &str, email: &str) -> Result<String, StoreFail> {
    let report = bh.report.clone().unwrap_or_default();
    docstore::with_lock(storage::DOC, || -> Result<String, StoreFail> {
        let (target, current) = if action == "create" {
            if !storage::save_report(&report, Some(email))? {
                let id = py::strip(&py::str_or_empty(report.get("BoreholeID"))).to_lowercase();
                return Err(StoreFail::Problem(id));
            }
            let target = py::str_or_empty(report.get("BoreholeID"));
            details::delete_details(&target)?;
            (target, None)
        } else {
            let target = bh.existing_id.clone().unwrap_or_default();
            let updates: Record = report
                .iter()
                .filter(|(k, _)| storage::is_editable(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if storage::update_report(&target, &updates, |_| Ok(()), |_| Ok(()))?.is_none() {
                return Err(StoreFail::Problem("the log no longer exists".into()));
            }
            let current = details::get_details(&target)?;
            (target, Some(current))
        };
        let mut merged = Map::new();
        for key in ["layers", "spt", "samples", "core"] {
            let value = if bh.replace.iter().any(|r| r == key) {
                bh.depth.get(key).cloned().unwrap_or(json!([]))
            } else {
                current
                    .as_ref()
                    .and_then(|c| c.get(key))
                    .cloned()
                    .unwrap_or(json!([]))
            };
            merged.insert(key.to_string(), value);
        }
        let any = merged.values().any(py::truthy);
        if any || current.as_ref().is_some_and(|c| !c.is_empty()) {
            let payload = details::details_in(&merged)
                .map_err(|e| StoreFail::Problem(e.summary("DetailsIn")))?;
            details::save_details(&target, &payload, email)?;
        }
        Ok(target)
    })
}

/// Stores the boreholes, depth data and laboratory results of a plan.
pub fn apply(plan: &Plan, user: &Importer, filename: &str) -> AppResult<Value> {
    let email = user.email.clone();
    let mut done: IndexMap<&str, usize> = [
        "created",
        "updated",
        "skipped",
        "failed",
        "lab_created",
        "lab_updated",
    ]
    .iter()
    .map(|k| (*k, 0))
    .collect();
    let mut problems: Vec<Value> = Vec::new();
    let projects: HashMap<String, Value> = records::list_records("projects")?
        .iter()
        .map(|p| {
            (
                py::strip(&py::str_or_empty(p.get("name"))).to_lowercase(),
                p.get("id").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    let note = if filename.is_empty() {
        "AGS4 import".to_string()
    } else {
        format!("AGS4 import: {}", py::truncate(&ascii(filename), 120))
    };
    for bh in &plan.boreholes {
        let action = bh.action.as_str();
        if action == "skip" || action == "error" {
            *done
                .entry(if action == "skip" {
                    "skipped"
                } else {
                    "failed"
                })
                .or_default() += 1;
        } else {
            match store_borehole(bh, action, &email) {
                Ok(target) => {
                    *done
                        .entry(if action == "create" {
                            "created"
                        } else {
                            "updated"
                        })
                        .or_default() += 1;
                    audit::record(
                        &email,
                        "log.imported",
                        &target,
                        Some(json!({"strata": bh.count("layers"), "spt": bh.count("spt"),
                                    "samples": bh.count("samples"), "core": bh.count("core"), "mode": action})),
                        false,
                    );
                }
                Err(StoreFail::Problem(why)) => {
                    problems.push(msg(
                        "{id}: not imported ({why})",
                        &[("id", bh.id.clone()), ("why", why)],
                    ));
                    *done.entry("failed").or_default() += 1;
                    continue;
                }
                Err(StoreFail::App(err)) => return Err(err),
            }
        }
        if action == "error" {
            continue;
        }
        let borehole = bh
            .existing_id
            .clone()
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| bh.id.clone());
        let project_name = bh
            .report
            .as_ref()
            .map(|r| py::str_or_empty(r.get("ProjectName")))
            .unwrap_or_default();
        let project_id = projects
            .get(&py::strip(&project_name).to_lowercase())
            .filter(|v| py::truthy(v));
        for entry in &bh.lab {
            if entry.action == "skip" {
                continue;
            }
            let result = (|| -> AppResult<&'static str> {
                if entry.action == "overwrite" {
                    let id = entry.record_id.as_ref().map(py::str_of).unwrap_or_default();
                    let prev = records::get_record("lab_tests", &id)?;
                    let mut merged: Record = prev
                        .iter()
                        .filter(|(k, _)| !k.starts_with('_'))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    let mut results = prev
                        .get("results")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    for (k, v) in &entry.results {
                        results.insert(k.clone(), v.clone());
                    }
                    merged.insert("results".into(), Value::Object(results));
                    merged.insert("status".into(), json!("done"));
                    records::save("lab_tests", &merged, &email, Some(&id), None)?;
                    Ok("lab_updated")
                } else {
                    let mut data = Record::new();
                    data.insert("borehole_id".into(), json!(borehole));
                    data.insert("sample_ref".into(), json!(entry.sample_ref));
                    data.insert("depth_top".into(), json!(entry.depth_top));
                    data.insert("test_type".into(), json!(entry.test_type));
                    data.insert("status".into(), json!("done"));
                    data.insert("results".into(), Value::Object(entry.results.clone()));
                    if let Some(base) = entry.depth_base.filter(|b| *b > entry.depth_top) {
                        data.insert("depth_base".into(), json!(base));
                    }
                    if let Some(id) = project_id {
                        data.insert("project_id".into(), id.clone());
                    }
                    data.insert("remarks".into(), json!(note));
                    if !entry.standard.is_empty() {
                        data.insert("standard".into(), json!(entry.standard));
                    }
                    records::save("lab_tests", &data, &email, None, None)?;
                    Ok("lab_created")
                }
            })();
            match result {
                Ok(key) => *done.entry(key).or_default() += 1,
                Err(err @ (AppError::Invalid(_) | AppError::Conflict(_) | AppError::NotFound)) => {
                    let why = match err {
                        AppError::NotFound => entry
                            .record_id
                            .as_ref()
                            .map(py::str_of)
                            .unwrap_or_else(|| "Not Found".into()),
                        other => other.detail_text(),
                    };
                    problems.push(msg(
                        "{id} {sample}: laboratory result not imported ({why})",
                        &[
                            ("id", borehole.clone()),
                            ("sample", entry.sample_ref.clone()),
                            ("why", why),
                        ],
                    ));
                }
                Err(other) => return Err(other),
            }
        }
    }
    let mut out = Map::new();
    for (k, v) in done {
        out.insert(k.into(), json!(v));
    }
    problems.truncate(MAX_MESSAGES);
    out.insert("problems".into(), Value::Array(problems));
    Ok(Value::Object(out))
}

/// Parse and plan in one step (used by the preview and the import).
pub fn run(
    text: &str,
    project_name: &str,
    include_lab: bool,
    on_duplicate: &str,
    user: Option<&Importer>,
) -> AppResult<Result<Plan, AgsImportError>> {
    if on_duplicate != "skip" && on_duplicate != "overwrite" {
        return Ok(Err(AgsImportError(
            "Choose skip or overwrite for boreholes that already exist".into(),
        )));
    }
    let parsed = match parse(text) {
        Ok(p) => p,
        Err(e) => return Ok(Err(e)),
    };
    build_plan(parsed, project_name, include_lab, on_duplicate, user).map(Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(messages: &[Value]) -> Vec<String> {
        messages
            .iter()
            .map(|m| m["text"].as_str().unwrap().to_string())
            .collect()
    }

    fn plan_of(text: &str) -> Plan {
        crate::docstore::init_for_unit_tests();
        run(text, "", true, "skip", None).unwrap().unwrap()
    }

    #[test]
    fn small_helpers() {
        assert_eq!(
            splitlines("a\u{b}b\u{1c}c\u{85}d\u{2028}e\r\nf\rg\n"),
            vec!["a", "b", "c", "d", "e", "f", "g"]
        );
        assert!(
            quoted_line("\"a\",\"b\"\"c\"") && !quoted_line("\"a\"\"") && !quoted_line("a,\"b\"")
        );
        assert_eq!(num(Some(" <1,5 ")), Some(1.5));
        assert_eq!(num(Some("abc")), None);
        assert_eq!(fmt(Some(10.000001), 2), "10");
        assert_eq!(fmt(Some(-0.0001), 2), "0");
        assert_eq!(fmt(Some(27.5), 6), "27.5");
        assert_eq!(
            dms(Some("-06:10:30.44")).map(|x| (x * 1e6).round() / 1e6),
            Some(-6.175122)
        );
        assert_eq!(uscs_in_description("Pasir (SP) padat"), Some("SP".into()));
        assert_eq!(uscs_in_description("Lempung (CL-ML)"), Some("CL-ML".into()));
        assert_eq!(uscs_in_description("(XX) (CH)"), Some("CH".into()));
        assert_eq!(uscs_in_remark("USCS:  sm, x"), Some("sm".into()));
        assert_eq!(reported_refusal(" 50 / 80 mm"), Some((50.0, 80.0)));
        assert_eq!(
            parse_loca_rem("USCS: CH. Average SPT N60: 27.5. Core size: NQ wireline (core 47.6 mm). Target depth: 30 m. Soil: Lempung. Remarks: x"),
            vec![("USCS_Class", "CH".to_string()), ("Avg_SPT_N60", "27.5".into()), ("CoreSize", "NQ".into()),
                 ("TargetDepth_m", "30".into()), ("SoilDescription", "Lempung".into()), ("Remarks", "x".into())]
        );
        assert_eq!(
            parse_loca_rem("Just a note"),
            vec![("Remarks", "Just a note".to_string())]
        );
    }

    #[test]
    fn validation_messages() {
        // test_ags_import.test_validation_messages
        let text = [
            "\"GROUP\",\"PROJ\"",
            "\"HEADING\",\"PROJ_ID\",\"PROJ_NAME\"",
            "\"UNIT\",\"\",\"\"",
            "\"TYPE\",\"ID\",\"X\"",
            "\"DATA\",\"P1\",\"Proyek Uji\"",
            "",
            "\"GROUP\",\"LOCA\"",
            "\"HEADING\",\"LOCA_ID\",\"LOCA_FDEP\",\"LOCA_STAR\"",
            "\"UNIT\",\"\",\"ft\",\"\"",
            "\"TYPE\",\"ID\",\"2DP\",\"DT\"",
            "\"DATA\",\"BH-A\",\"32.81\",\"2026-01-05\"",
            "\"DATA\",\"BH-A\",\"10\",\"2026-01-05\"",
            "\"DATA\",\"BH-B\",\"5\"",
            "",
            "\"GROUP\",\"GEOL\"",
            "\"HEADING\",\"LOCA_ID\",\"GEOL_TOP\",\"GEOL_BASE\",\"GEOL_DESC\"",
            "\"UNIT\",\"\",\"m\",\"m\",\"\"",
            "\"TYPE\",\"ID\",\"2DP\",\"2DP\",\"X\"",
            "\"DATA\",\"BH-A\",\"0\",\"10\",\"Pasir (SP)\"",
            "\"DATA\",\"BH-Z\",\"0\",\"1\",\"Orphan\"",
            "",
            "\"GROUP\",\"XXXX\"",
            "\"HEADING\",\"LOCA_ID\"",
            "\"UNIT\",\"\"",
            "\"TYPE\",\"ID\"",
            "\"DATA\",\"BH-A\"",
            "",
            "BAD,\"LINE\"",
        ]
        .join("\r\n")
            + "\r\n";
        let plan = plan_of(&text);
        let (errors, warnings) = (texts(&plan.errors), texts(&plan.warnings));
        assert!(errors.iter().any(|e| e.contains("same key fields")));
        assert!(errors.iter().any(|e| e.contains("DATA row has {n} fields")));
        assert!(errors.iter().any(|e| e.contains("instead of GROUP")));
        assert!(warnings.iter().any(|w| w.contains("not in LOCA")));
        assert!(warnings
            .iter()
            .any(|w| w.contains("Group {group} is not imported")));
        assert!(warnings.iter().any(|w| w.contains("converted from {unit}")));
        let bh = &plan.boreholes[0];
        assert_eq!((bh.id.as_str(), bh.action.as_str()), ("BH-A", "create"));
        let final_depth: f64 = bh.report.as_ref().unwrap()["FinalDepth_m"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(final_depth, 10.0);
        assert_eq!(bh.depth["layers"][0]["uscs"], json!("SP"));
        assert!(bh
            .messages
            .iter()
            .any(|m| m["text"].as_str().unwrap().contains("No contractor")));
    }

    #[test]
    fn ags3_file() {
        let text = [
            "\"**PROJ\"",
            "\"*PROJ_ID\",\"*PROJ_NAME\"",
            "\"<UNITS>\",\"\",\"\"",
            "\"P3\",\"Jalan Tol Uji\"",
            "",
            "\"**HOLE\"",
            "\"*HOLE_ID\",\"*HOLE_TYPE\",\"*HOLE_FDEP\",\"*HOLE_STAR\"",
            "\"<UNITS>\",\"\",\"\",\"m\",\"dd/mm/yyyy\"",
            "\"BH3\",\"CP\",\"15.0\",\"04/03/2026\"",
            "",
            "\"**GEOL\"",
            "\"*HOLE_ID\",\"*GEOL_TOP\",\"*GEOL_BASE\",\"*GEOL_DESC\"",
            "\"<UNITS>\",\"\",\"m\",\"m\",\"\"",
            "\"BH3\",\"0.0\",\"15.0\",\"Lempung\"",
            "\"<CONT>\",\"\",\"\",\" kaku\"",
            "",
            "\"**WSTK\"",
            "\"*HOLE_ID\",\"*WSTK_DEP\",\"*WSTK_NMIN\",\"*WSTK_POST\"",
            "\"<UNITS>\",\"\",\"m\",\"min\",\"m\"",
            "\"BH3\",\"4.5\",\"20\",\"3.9\"",
        ]
        .join("\r\n");
        let plan = plan_of(&text);
        assert_eq!(plan.format, "AGS3");
        let bh = &plan.boreholes[0];
        assert_eq!(
            (bh.id.as_str(), bh.action.as_str()),
            ("BH3", "create"),
            "{:?}",
            bh.messages
        );
        let report = bh.report.as_ref().unwrap();
        assert_eq!(report["StartDate"], json!("2026-03-04"));
        assert_eq!(report["GroundwaterDepth_m"], json!("3.9"));
        assert_eq!(bh.depth["layers"][0]["description"], json!("Lempung kaku"));
    }

    #[test]
    fn not_an_ags_file() {
        let err = parse("BoreholeID,ProjectName\nBH-1,X\n").unwrap_err();
        assert!(err.0.contains("not an AGS4 file"));
        assert_eq!(parse("\u{feff}  \r\n").unwrap_err().0, "The file is empty");
    }

    #[test]
    fn spt_increments() {
        let g = Group {
            headings: [
                "ISPT_TOP",
                "ISPT_INC3",
                "ISPT_INC4",
                "ISPT_INC5",
                "ISPT_INC6",
                "ISPT_PEN3",
                "ISPT_PEN4",
                "ISPT_PEN5",
                "ISPT_PEN6",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            ..Group::default()
        };
        let mut log = Log::default();
        let rd = Reader::new(&g, &mut log);
        let row: Row = [
            ("ISPT_TOP", "3.00"),
            ("ISPT_SEAT", "4"),
            ("ISPT_INC3", "5"),
            ("ISPT_INC4", "5"),
            ("ISPT_INC5", "6"),
            ("ISPT_INC6", "6"),
            ("ISPT_PEN3", "75"),
            ("ISPT_PEN4", "75"),
            ("ISPT_PEN5", "75"),
            ("ISPT_PEN6", "75"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let t = spt(&row, &rd).unwrap();
        assert_eq!(
            (
                t["seat"].clone(),
                t["inc1"].clone(),
                t["inc2"].clone(),
                t["penetration_mm"].clone()
            ),
            (json!(4), json!(10), json!(12), Value::Null)
        );
        let refusal: Row = [("ISPT_TOP", "27"), ("ISPT_REP", "50/80mm")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let t = spt(&refusal, &rd).unwrap();
        assert_eq!(
            (t["inc1"].clone(), t["penetration_mm"].clone()),
            (json!(50), json!(80))
        );
    }
}
