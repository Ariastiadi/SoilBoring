//! Commercial ERP calculations (blueprint A.1), port of `erp_commercial.py` and of the hooks in
//! `entities_commercial.py` (the entity definitions themselves are in `data/entities.json`).
//!
//! * Project difficulty index and risk premium (A.1.3): 16 factors scored 1–5, weighted average,
//!   rounded to an index 1–5, looked up in the risk premium table.
//! * Pricing & Budgeting Decision, PBD (A.1.1, A.1.4): project cost budget (ABP) from budget
//!   lines priced at the unit cost (HPJ) of the price list, risk premium and margin on the ABP,
//!   bid price, minimum client price, ratio ABP / revenue.
//! * Conversion to client rates (A.1.5): quotation items from an approved PBD.
//! * PBD check against the government cost references: AHSP indirect cost of 10–15% (Permen
//!   PUPR 8/2023 Art. 11(3)) and the consultancy direct-cost guide of 40% (INKINDO 2025).
//! * Client decision (A.1.2), weekly work plan and budget drawdown (A.1.6) with earned value
//!   management (PMI / ANSI-EIA-748: PV, EV, AC, CV, SV, CPI, SPI, EAC, ETC, VAC, TCPI), bank
//!   guarantees and SKBDN (A.1.9), client card, receivable aging, NPAR and an indicative expected
//!   credit loss by days past due (PSAK 109 simplified approach) (A.1.10–A.1.12), commercial
//!   overview for the management dashboard (A.1.14).
//!
//! The functions work on plain records and never read the store themselves: the hooks at the
//! end of this file and the router pass in what they need. Labels are English; the interface
//! translates them. Money is IDR; percentages are given as 0–100.
//!
//! Numbers follow the Python module: `idr()` values are Python ints (JSON integers), the other
//! figures floats; sums use Python's compensated `sum()` (an empty sum is the int `0`).
//! Python's `CommercialError` is [`AppError::Invalid`] here (the hooks answer it with 422 like
//! `records.RecordError`); inputs on which Python crashed give [`AppError::Internal`].

use std::collections::{HashMap, HashSet};

use chrono::{Duration, Local, NaiveDate};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::calcbase::{
    axis, chart, float, item, opt, parse_py_float, py_round, py_sum, series_xy, table, Calc,
};
use crate::error::{AppError, AppResult};
use crate::py;
use crate::records::{self, Record};

pub type Rec = Map<String, Value>;

/// `CommercialError(message)`: input that cannot be stored; the message is shown to the user.
fn commercial(message: &str) -> AppError {
    AppError::Invalid(message.to_string())
}

// --------------------------------------------------------------------------- regions

pub const PROVINCES: [(&str, &str); 38] = [
    ("AC", "Aceh"),
    ("SU", "Sumatera Utara"),
    ("SB", "Sumatera Barat"),
    ("RI", "Riau"),
    ("KR", "Kepulauan Riau"),
    ("JA", "Jambi"),
    ("SS", "Sumatera Selatan"),
    ("BB", "Kepulauan Bangka Belitung"),
    ("BE", "Bengkulu"),
    ("LA", "Lampung"),
    ("JK", "DKI Jakarta"),
    ("JB", "Jawa Barat"),
    ("BT", "Banten"),
    ("JT", "Jawa Tengah"),
    ("YO", "DI Yogyakarta"),
    ("JI", "Jawa Timur"),
    ("BA", "Bali"),
    ("NB", "Nusa Tenggara Barat"),
    ("NT", "Nusa Tenggara Timur"),
    ("KB", "Kalimantan Barat"),
    ("KT", "Kalimantan Tengah"),
    ("KS", "Kalimantan Selatan"),
    ("KI", "Kalimantan Timur"),
    ("KU", "Kalimantan Utara"),
    ("SA", "Sulawesi Utara"),
    ("GO", "Gorontalo"),
    ("ST", "Sulawesi Tengah"),
    ("SR", "Sulawesi Barat"),
    ("SN", "Sulawesi Selatan"),
    ("SG", "Sulawesi Tenggara"),
    ("MA", "Maluku"),
    ("MU", "Maluku Utara"),
    ("PA", "Papua"),
    ("PB", "Papua Barat"),
    ("PD", "Papua Barat Daya"),
    ("PS", "Papua Selatan"),
    ("PT", "Papua Tengah"),
    ("PE", "Papua Pegunungan"),
];

/// A region zone of the blueprint ("ZONA WILAYAH").
pub struct Zone {
    pub zone: &'static str,
    pub no: i64,
    pub provinces: &'static str,
    pub index: i64,
    pub codes: &'static [&'static str],
}

const fn z(
    zone: &'static str,
    no: i64,
    provinces: &'static str,
    index: i64,
    codes: &'static [&'static str],
) -> Zone {
    Zone {
        zone,
        no,
        provinces,
        index,
        codes,
    }
}

pub const ZONES: [Zone; 14] = [
    z("A", 1, "Banten, Jawa Barat", 1, &["BT", "JB"]),
    z("B", 2, "DKI Jakarta (incl. the airport area)", 1, &["JK"]),
    z(
        "C",
        3,
        "Jawa Tengah, Jawa Timur, DI Yogyakarta",
        1,
        &["JT", "JI", "YO"],
    ),
    z(
        "D",
        4,
        "South Sumatra (Sumatera Selatan, Bengkulu, Bangka Belitung, Lampung)",
        2,
        &["SS", "BE", "BB", "LA"],
    ),
    z(
        "E",
        5,
        "Central Sumatra (Sumatera Barat, Riau, Jambi)",
        2,
        &["SB", "RI", "JA"],
    ),
    z(
        "F",
        6,
        "North Sumatra (Sumatera Utara, Aceh)",
        2,
        &["SU", "AC"],
    ),
    z("G", 7, "Bali, NTB, NTT", 3, &["BA", "NB", "NT"]),
    z("H", 8, "Kepulauan Riau", 3, &["KR"]),
    z(
        "I",
        9,
        "Kalimantan Barat, Kalimantan Selatan, Kalimantan Timur",
        4,
        &["KB", "KS", "KI"],
    ),
    z(
        "J",
        10,
        "Kalimantan Tengah, Kalimantan Utara",
        4,
        &["KT", "KU"],
    ),
    // Sulawesi Tenggara is not in the blueprint table; placed with its neighbours in zone K.
    z(
        "K",
        11,
        "Sulawesi Selatan, Sulawesi Tengah, Sulawesi Barat",
        4,
        &["SN", "ST", "SR", "SG"],
    ),
    z("L", 12, "Sulawesi Utara, Gorontalo", 5, &["SA", "GO"]),
    z("M", 13, "Maluku, Maluku Utara", 5, &["MA", "MU"]),
    // The provinces formed from Papua and Papua Barat since 2022 stay in zone N.
    z(
        "N",
        14,
        "Papua, Papua Barat",
        5,
        &["PA", "PB", "PD", "PS", "PT", "PE"],
    ),
];

/// `ZONE_INDEX[zone]`.
pub fn zone_index(zone: &str) -> Option<i64> {
    ZONES.iter().find(|z| z.zone == zone).map(|z| z.index)
}

/// `PROVINCE_ZONE[code]`.
pub fn province_zone(code: &str) -> Option<&'static str> {
    ZONES
        .iter()
        .find(|z| z.codes.contains(&code))
        .map(|z| z.zone)
}

/// `PROVINCE_NAME[code]`.
pub fn province_name(code: &str) -> Option<&'static str> {
    PROVINCES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

// --------------------------------------------------------------------------- company defaults

/// One difficulty factor (`{"key", "factor", "weight", "levels"}`).
#[derive(Debug, Clone, PartialEq)]
pub struct Factor {
    pub key: String,
    pub factor: String,
    pub weight: f64,
    pub levels: Vec<String>,
}

impl Factor {
    fn to_value(&self) -> Value {
        json!({"key": self.key, "factor": self.factor, "weight": float(self.weight), "levels": self.levels})
    }
}

/// The 16 factors of the blueprint's "Indeks Kesulitan Proyek" sheet with its level
/// descriptions (1 very easy … 5 very difficult). Equal weights: the sheet takes the plain
/// aggregate.
const DEFAULT_FACTORS: [(&str, &str, [&str; 5]); 16] = [
    (
        "zone",
        "Region zone",
        [
            "Zone A–C (Java and Jakarta)",
            "Zone D–F (Sumatra)",
            "Zone G–H (Bali, Nusa Tenggara, Riau Islands)",
            "Zone I–K (Kalimantan, Sulawesi)",
            "Zone L–N (North Sulawesi, Gorontalo, Maluku, Papua)",
        ],
    ),
    (
        "access",
        "Road access to the site",
        [
            "Paved road to the site",
            "Good road, short unpaved stretch",
            "Unpaved road, passable in the dry season",
            "Off-road: 4×4, track or river crossing",
            "No road: on foot, by boat or by air",
        ],
    ),
    (
        "rig_move",
        "Time to move the rig to the boring points",
        [
            "1–3 days",
            "3–7 days",
            "7–10 days",
            "10–14 days",
            "More than 14 days",
        ],
    ),
    (
        "settlement",
        "Distance to the nearest settlement",
        [
            "Less than 1 km",
            "1–2 km",
            "2–3 km",
            "3–5 km",
            "More than 5 km",
        ],
    ),
    (
        "location",
        "Work location",
        [
            "Open area, fenced",
            "Around existing buildings",
            "Coast or swamp",
            "Oil and gas or industrial area, coast, swamp",
            "Forest, plantation or mountains",
        ],
    ),
    (
        "spread",
        "Spread of the work",
        [
            "One area",
            "Split over 2 areas",
            "Split over 3 areas",
            "Split over 4 areas",
            "Split over more than 4 areas",
        ],
    ),
    (
        "soil",
        "Soil layers",
        [
            "Very soft to soft soil",
            "Medium soil",
            "Hard soil, gravel, or soil with rock",
            "Gravel and rock strata",
            "Rock strata throughout",
        ],
    ),
    (
        "water_depth",
        "Water depth to the seabed (over-water work)",
        [
            "None (on land)",
            "1–5 m",
            "5–10 m",
            "10–15 m",
            "More than 15 m",
        ],
    ),
    (
        "depth",
        "Drilling depth",
        [
            "Up to 30 m",
            "31–60 m",
            "61–80 m",
            "81–100 m",
            "More than 100 m",
        ],
    ),
    (
        "hse",
        "HSE requirements",
        [
            "None, or the company's own HSE procedure",
            "Local site rules",
            "Industrial estate rules",
            "HSE standard of an EPC contractor",
            "Oil and gas or mining HSE standard",
        ],
    ),
    (
        "land",
        "Land status",
        [
            "Owned by the client, cleared",
            "Owned by the client",
            "Owned by the client or not yet cleared",
            "Not yet cleared, access through third parties",
            "Not yet cleared, access disputed",
        ],
    ),
    (
        "water",
        "Water supply for drilling",
        [
            "Easy, at the site",
            "Easy, close by",
            "Easy to difficult",
            "Difficult, trucked in",
            "Very difficult",
        ],
    ),
    (
        "ground",
        "Ground conditions",
        [
            "Flat, dry and firm",
            "Flat and dry",
            "Flat and waterlogged",
            "Flat, dry to waterlogged, or shallow nearshore (< 8 m)",
            "Hilly, slopes, river, or deep offshore (> 8 m)",
        ],
    ),
    (
        "utilities",
        "Underground facilities (pipes, cables)",
        [
            "None",
            "None known",
            "None expected, to be checked",
            "May be present",
            "Present (live services)",
        ],
    ),
    (
        "permits",
        "Medical check-up, work permits, safety and security",
        [
            "Easy",
            "Easy, standard induction",
            "Moderate",
            "Strict",
            "Very strict",
        ],
    ),
    (
        "allocation",
        "Project allocation (share of the company's crews and rigs tied up)",
        ["None", "Partly", "About half", "Mostly", "Fully"],
    ),
];

/// `DEFAULT_FACTORS`.
pub fn default_factors() -> Vec<Factor> {
    DEFAULT_FACTORS
        .iter()
        .map(|(key, factor, levels)| Factor {
            key: (*key).into(),
            factor: (*factor).into(),
            weight: 1.0,
            levels: levels.iter().map(|l| (*l).to_string()).collect(),
        })
        .collect()
}

/// "Kompensasi Index Kesulitan": index → risk premium (% of the project cost budget).
pub const DEFAULT_PREMIUMS: [(i64, f64); 5] = [(1, 5.0), (2, 8.0), (3, 11.0), (4, 14.0), (5, 17.0)];

/// Approval authority of the pricing committee by bid value (the blueprint's PBD sheet).
const DEFAULT_APPROVAL_LIMITS: [(Option<f64>, &str); 4] = [
    (Some(2e9), "Approver 1"),
    (Some(5e9), "Approvers 1 and 2"),
    (Some(10e9), "Approvers 1, 2 and 3"),
    (None, "Approvers 1 to 4"),
];

pub const DEFAULT_MAX_COST_RATIO: f64 = 75.0; // ABP / project revenue, %
pub const DEFAULT_MARGIN: f64 = 30.0; // % of the ABP
/// NPAR: company rule, days since the invoice date (see the Python module for the bank and
/// PSAK 109 rules it is compared with).
pub const DEFAULT_NPAR_DAYS: f64 = 90.0;
pub const DEFAULT_PAYMENT_DAYS: f64 = 30.0; // due date when an invoice has none
pub const DEFAULT_GUARANTEE_WARNING_DAYS: f64 = 30.0;

/// Earned value tolerance: CPI or SPI below the warning index is a warning (company setting),
/// below the watch index a remark to watch.
pub const DEFAULT_EVM_WARNING_INDEX: f64 = 0.90;
pub const EVM_WATCH_INDEX: f64 = 0.95;

/// Permen PUPR No. 8 Tahun 2023 Art. 11(3): indirect cost 10–15% of the direct cost.
pub const AHSP_INDIRECT_MIN_PCT: f64 = 10.0;
pub const AHSP_INDIRECT_MAX_PCT: f64 = 15.0;
/// INKINDO 2025 section II.6: direct (non-personnel) cost at most 40% of the contract value.
pub const CONSULTANCY_DIRECT_MAX_PCT: f64 = 40.0;
pub const COST_REFERENCES: [(&str, &str); 2] = [
    (
        "ahsp",
        "Government construction work: AHSP (Permen PUPR 8/2023)",
    ),
    (
        "consultancy",
        "Government consultancy: billing rates and direct cost (INKINDO, LKPP)",
    ),
];

/// Expected credit loss bands by days past due (PSAK 109 simplified approach, provision matrix).
pub const ECL_BUCKETS: [(&str, &str); 7] = [
    ("current", "Not yet due"),
    ("d1_30", "1–30 days overdue"),
    ("d31_60", "31–60 days overdue"),
    ("d61_90", "61–90 days overdue"),
    ("d91_180", "91–180 days overdue"),
    ("d181_360", "181–360 days overdue"),
    ("over_360", "More than 360 days overdue"),
];
/// Example rates only; finance sets them from the company's own loss history.
pub const DEFAULT_ECL_RATES: [(&str, f64); 7] = [
    ("current", 1.0),
    ("d1_30", 2.0),
    ("d31_60", 5.0),
    ("d61_90", 10.0),
    ("d91_180", 25.0),
    ("d181_360", 50.0),
    ("over_360", 100.0),
];

pub const SECTIONS: [(&str, &str); 11] = [
    ("work", "Work items (price list)"),
    ("pre_project", "Pre-project (solicitation) cost"),
    ("labour", "Labour"),
    ("accommodation", "Accommodation and per diem"),
    ("operations", "Operations"),
    ("equipment", "Equipment"),
    ("consumables", "Consumables"),
    ("subcontract", "Subcontract"),
    ("mobilisation", "Mobilisation"),
    ("demobilisation", "Demobilisation"),
    ("other", "Other"),
];
const MOB_SECTIONS: [&str; 2] = ["mobilisation", "demobilisation"];

fn section_label(key: &str) -> String {
    SECTIONS
        .iter()
        .find(|(k, _)| *k == key)
        .map_or_else(|| key.to_string(), |(_, l)| (*l).to_string())
}

// --------------------------------------------------------------------------- small helpers

/// `num`: `float(value)` for anything but `None`, `""` and booleans; `None` when it cannot be
/// converted or is not finite. (Unlike the worksheet `num`, a decimal comma is not accepted.)
pub fn num(value: Option<&Value>) -> Option<f64> {
    let out = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) if !s.is_empty() => parse_py_float(s)?,
        _ => return None,
    };
    out.is_finite().then_some(out)
}

fn num_of(record: &Rec, key: &str) -> Option<f64> {
    num(record.get(key))
}

/// `idr`: whole rupiah, half up (a Python int).
pub fn idr(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// A Python int held as an f64 (from `idr`, a count, ...) as JSON.
pub fn int_value(x: f64) -> Value {
    if x.is_finite() && x.abs() < 9.0e18 {
        json!(x as i64)
    } else {
        float(x)
    }
}

fn opt_int(x: Option<f64>) -> Value {
    x.map_or(Value::Null, int_value)
}

/// `round_up(value, step)` with step > 0.
pub fn round_up(value: f64, step: f64) -> f64 {
    if step > 0.0 {
        (value / step - 1e-9).ceil() * step
    } else {
        value
    }
}

/// `pct(part, whole, digits)`: `round(part / whole * 100, digits)`, `None` for a zero whole.
pub fn pct(part: f64, whole: f64, digits: i32) -> Option<f64> {
    (whole != 0.0).then(|| py_round(part / whole * 100.0, digits))
}

/// `check(level, text, **vars)`: a remark shown with the record.
fn check(level: &str, text: &str, vars: Vec<(&str, Value)>) -> Value {
    let mut v = Map::new();
    for (k, x) in vars {
        v.insert(k.to_string(), x);
    }
    json!({"level": level, "text": text, "vars": Value::Object(v)})
}

/// `x or ""` (the value itself when truthy).
fn or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(v) if py::truthy(v) => v.clone(),
        _ => json!(""),
    }
}

fn truthy(record: &Rec, key: &str) -> bool {
    py::truthy_opt(record.get(key))
}

/// `str(record.get(key) or "")`.
fn text(record: &Rec, key: &str) -> String {
    py::str_or_empty(record.get(key))
}

fn get_or_null(record: &Rec, key: &str) -> Value {
    record.get(key).cloned().unwrap_or(Value::Null)
}

/// `record.get(key) == text` (Python equality with a string).
fn is(record: &Rec, key: &str, value: &str) -> bool {
    record.get(key).and_then(Value::as_str) == Some(value)
}

/// The objects of a list field (`record.get(key) or []`).
fn rows<'a>(record: &'a Rec, key: &str) -> Vec<&'a Rec> {
    match record.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

fn non_empty(record: Option<&Rec>) -> Option<&Rec> {
    record.filter(|r| !r.is_empty())
}

/// Python `sum()` of floats as JSON: the int `0` for an empty sum.
fn fsum_value(xs: &[f64]) -> Value {
    if xs.is_empty() {
        json!(0)
    } else {
        float(py_sum(xs))
    }
}

/// `sum(num(x) or 0 for x in ...)`: an int `0` unless some term is a non-zero number.
fn sum_or_zero(xs: &[Option<f64>]) -> (f64, bool) {
    let nonzero: Vec<f64> = xs.iter().flatten().copied().filter(|x| *x != 0.0).collect();
    (py_sum(&nonzero), !nonzero.is_empty())
}

/// Python `int(value)` (truncating floats, parsing text); `None` where Python raises.
pub fn py_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => n.as_i64().or_else(|| {
            let x = n.as_f64()?;
            (x.is_finite() && x.abs() < 9.0e18).then(|| x.trunc() as i64)
        }),
        Value::String(s) => {
            let t = py::strip(s);
            let (sign, digits) = match t.strip_prefix('-') {
                Some(rest) => (-1, rest),
                None => (1, t.strip_prefix('+').unwrap_or(t)),
            };
            let chars: Vec<char> = digits.chars().collect();
            if chars.is_empty() || chars[0] == '_' || chars[chars.len() - 1] == '_' {
                return None;
            }
            let mut out: i64 = 0;
            let mut prev_underscore = false;
            for c in chars {
                if c == '_' {
                    if prev_underscore {
                        return None;
                    }
                    prev_underscore = true;
                    continue;
                }
                prev_underscore = false;
                let d = c.to_digit(10)?;
                out = out.checked_mul(10)?.checked_add(i64::from(d))?;
            }
            Some(sign * out)
        }
        _ => None,
    }
}

fn int_or_crash(value: &Value) -> AppResult<i64> {
    py_int(value).ok_or_else(|| {
        AppError::Internal(format!("invalid literal for int(): {}", py::repr_of(value)))
    })
}

/// Python list indexing `xs[k]` (negative indexes count from the end).
fn py_index(len: usize, k: i64) -> Option<usize> {
    let len = i64::try_from(len).ok()?;
    let i = if k < 0 { len + k } else { k };
    (0..len).contains(&i).then_some(i as usize)
}

// --------------------------------------------------------------------------- dates

/// `date.fromisoformat(text)` (the forms Python 3.11+ accepts).
pub fn iso_date(text: &str) -> Option<NaiveDate> {
    if !py::is_iso_date(text) {
        return None;
    }
    let b = text.as_bytes();
    let n = |s: &[u8]| {
        s.iter()
            .fold(0u32, |acc, d| acc * 10 + u32::from(d.wrapping_sub(b'0')))
    };
    let week = |y: u32, w: u32, d: u32| {
        use chrono::Weekday::*;
        let day = [Mon, Tue, Wed, Thu, Fri, Sat, Sun][(d.clamp(1, 7) - 1) as usize];
        NaiveDate::from_isoywd_opt(y as i32, w, day)
    };
    match b.len() {
        10 if b[5] == b'W' => week(n(&b[..4]), n(&b[6..8]), n(&b[9..])),
        10 => NaiveDate::from_ymd_opt(n(&b[..4]) as i32, n(&b[5..7]), n(&b[8..])),
        8 if b[4] == b'-' => week(n(&b[..4]), n(&b[6..]), 1),
        8 if b[4] == b'W' => week(n(&b[..4]), n(&b[5..7]), n(&b[7..])),
        8 => NaiveDate::from_ymd_opt(n(&b[..4]) as i32, n(&b[4..6]), n(&b[6..])),
        7 => week(n(&b[..4]), n(&b[5..]), 1),
        _ => None,
    }
}

/// `parse_date`: `date.fromisoformat(str(value)[:10])`, `None` for empty or invalid values.
pub fn parse_date(value: Option<&Value>) -> Option<NaiveDate> {
    let v = value.filter(|v| py::truthy(v))?;
    iso_date(&py::truncate(&py::str_of(v), 10))
}

fn parse_date_str(value: Option<&str>) -> Option<NaiveDate> {
    value.and_then(|t| parse_date(Some(&json!(t))))
}

/// `date.today()`.
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// `day + timedelta(days=n)`; Python raises OverflowError outside years 1–9999.
fn add_days(day: NaiveDate, n: i64) -> AppResult<NaiveDate> {
    use chrono::Datelike;
    Duration::try_days(n)
        .and_then(|d| day.checked_add_signed(d))
        .filter(|d| (1..=9999).contains(&d.year()))
        .ok_or_else(|| AppError::Internal("date value out of range".into()))
}

fn iso(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

// --------------------------------------------------------------------------- settings

fn slug(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut out = String::new();
    let mut in_run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    let trimmed: String = out.trim_matches('_').chars().take(30).collect();
    if trimmed.is_empty() {
        "factor".into()
    } else {
        trimmed
    }
}

fn setting_rows<'a>(settings: Option<&'a Rec>, key: &str) -> Vec<&'a Rec> {
    settings.map(|s| rows(s, key)).unwrap_or_default()
}

/// `effective_factors`: the company's factors, or the defaults while the settings have none.
pub fn effective_factors(settings: Option<&Rec>) -> Vec<Factor> {
    let picked: Vec<&Rec> = setting_rows(settings, "difficulty_factors")
        .into_iter()
        .filter(|r| !py::strip(&text(r, "factor")).is_empty())
        .collect();
    if picked.is_empty() {
        return default_factors();
    }
    picked
        .iter()
        .map(|r| {
            let factor = r.get("factor").map(py::str_of).unwrap_or_default();
            let key = py::strip(&text(r, "key")).to_string();
            Factor {
                key: if key.is_empty() { slug(&factor) } else { key },
                factor: py::strip(&factor).to_string(),
                weight: num_of(r, "weight").unwrap_or(1.0),
                levels: (1..=5).map(|i| text(r, &format!("level_{i}"))).collect(),
            }
        })
        .collect()
}

/// `premium_table`: index → risk premium (%).
pub fn premium_table(settings: Option<&Rec>) -> Vec<(i64, f64)> {
    let mut table_: Vec<(i64, f64)> = DEFAULT_PREMIUMS.to_vec();
    for r in setting_rows(settings, "risk_premium_table") {
        if let (Some(index), Some(premium)) = (num_of(r, "index"), num_of(r, "premium_pct")) {
            let i = index.trunc();
            if (1.0..=5.0).contains(&i) {
                if let Some(slot) = table_.iter_mut().find(|(k, _)| *k == i as i64) {
                    slot.1 = premium;
                }
            }
        }
    }
    table_
}

fn premium_of(settings: Option<&Rec>, index: i64) -> Option<f64> {
    premium_table(settings)
        .into_iter()
        .find(|(k, _)| *k == index)
        .map(|(_, v)| v)
}

/// `approval_limits`: (upper limit, level) from small to large, the unlimited ones last.
pub fn approval_limits(settings: Option<&Rec>) -> Vec<(Option<f64>, String)> {
    let picked: Vec<&Rec> = setting_rows(settings, "approval_limits")
        .into_iter()
        .filter(|r| !py::strip(&text(r, "level")).is_empty())
        .collect();
    if picked.is_empty() {
        return DEFAULT_APPROVAL_LIMITS
            .iter()
            .map(|(a, b)| (*a, (*b).to_string()))
            .collect();
    }
    let limits: Vec<(Option<f64>, String)> = picked
        .iter()
        .map(|r| {
            let level = r.get("level").map(py::str_of).unwrap_or_default();
            (num_of(r, "up_to"), py::strip(&level).to_string())
        })
        .collect();
    let mut with: Vec<(Option<f64>, String)> =
        limits.iter().filter(|x| x.0.is_some()).cloned().collect();
    with.sort_by(|a, b| {
        a.0.unwrap_or(0.0)
            .partial_cmp(&b.0.unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    with.extend(limits.into_iter().filter(|x| x.0.is_none()));
    with
}

/// `ecl_rates`: loss rates (%) by days past due, the company settings over the defaults.
pub fn ecl_rates(settings: Option<&Rec>) -> Vec<(&'static str, f64)> {
    let mut rates: Vec<(&'static str, f64)> = DEFAULT_ECL_RATES.to_vec();
    for r in setting_rows(settings, "ecl_rates") {
        let rate = num_of(r, "rate_pct");
        let bucket = r.get("bucket").and_then(Value::as_str);
        if let (Some(bucket), Some(rate)) = (bucket, rate) {
            if let Some(slot) = rates.iter_mut().find(|(k, _)| *k == bucket) {
                // max(0.0, min(100.0, rate)), keeping Python's choice of operand
                let capped = if rate < 100.0 { rate } else { 100.0 };
                slot.1 = if capped > 0.0 { capped } else { 0.0 };
            }
        }
    }
    rates
}

fn ecl_rate(rates: &[(&'static str, f64)], key: &str) -> f64 {
    rates
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(0.0, |(_, v)| *v)
}

/// The settings that the calculations use (`config(settings)` without the tables for display).
#[derive(Debug, Clone)]
pub struct Cfg {
    pub factors: Vec<Factor>,
    pub max_cost_ratio_pct: f64,
    pub default_margin_pct: f64,
    pub npar_days: i64,
    pub payment_days: i64,
    pub guarantee_warning_days: i64,
    pub evm_warning_index: f64,
    pub ecl_source: &'static str,
}

fn setting(settings: Option<&Rec>, name: &str, default: f64) -> f64 {
    settings.and_then(|s| num_of(s, name)).unwrap_or(default)
}

fn trunc_int(x: f64) -> i64 {
    x.trunc() as i64
}

pub fn cfg(settings: Option<&Rec>) -> Cfg {
    let ecl_set = setting_rows(settings, "ecl_rates")
        .iter()
        .any(|r| truthy(r, "bucket") && num_of(r, "rate_pct").is_some());
    Cfg {
        factors: effective_factors(settings),
        max_cost_ratio_pct: setting(settings, "max_cost_ratio_pct", DEFAULT_MAX_COST_RATIO),
        default_margin_pct: setting(settings, "default_margin_pct", DEFAULT_MARGIN),
        npar_days: trunc_int(setting(settings, "npar_days", DEFAULT_NPAR_DAYS)),
        payment_days: trunc_int(setting(
            settings,
            "default_payment_days",
            DEFAULT_PAYMENT_DAYS,
        )),
        guarantee_warning_days: trunc_int(setting(
            settings,
            "guarantee_warning_days",
            DEFAULT_GUARANTEE_WARNING_DAYS,
        )),
        evm_warning_index: setting(settings, "evm_warning_index", DEFAULT_EVM_WARNING_INDEX),
        ecl_source: if ecl_set { "settings" } else { "default" },
    }
}

/// `config(settings)`: difficulty factors, risk premium table, zones, provinces and limits in
/// force, as the pricing page shows them.
pub fn config(settings: Option<&Rec>) -> Value {
    let c = cfg(settings);
    let ecl = ecl_rates(settings);
    let factors_set = setting_rows(settings, "difficulty_factors")
        .iter()
        .any(|r| !py::strip(&text(r, "factor")).is_empty());
    let premiums_set = settings.is_some_and(|s| truthy(s, "risk_premium_table"));
    let mut province_zone = Map::new();
    for z in &ZONES {
        for code in z.codes {
            province_zone.insert((*code).into(), json!(z.zone));
        }
    }
    json!({
        "factors": c.factors.iter().map(Factor::to_value).collect::<Vec<_>>(),
        "factors_source": if factors_set { "settings" } else { "default" },
        "premiums": premium_table(settings).iter()
            .map(|(k, v)| json!({"index": k, "premium_pct": float(*v)})).collect::<Vec<_>>(),
        "premiums_source": if premiums_set { "settings" } else { "default" },
        "approval_limits": approval_limits(settings).iter()
            .map(|(a, b)| json!({"up_to": opt(*a), "level": b})).collect::<Vec<_>>(),
        "max_cost_ratio_pct": float(c.max_cost_ratio_pct),
        "default_margin_pct": float(c.default_margin_pct),
        "npar_days": c.npar_days,
        "payment_days": c.payment_days,
        "guarantee_warning_days": c.guarantee_warning_days,
        "evm_warning_index": float(c.evm_warning_index),
        "evm_watch_index": EVM_WATCH_INDEX,
        "ecl_rates": ECL_BUCKETS.iter()
            .map(|(k, label)| json!({"key": k, "label": label, "rate_pct": float(ecl_rate(&ecl, k))}))
            .collect::<Vec<_>>(),
        "ecl_source": c.ecl_source,
        "ahsp_indirect_pct": [AHSP_INDIRECT_MIN_PCT, AHSP_INDIRECT_MAX_PCT],
        "consultancy_direct_max_pct": CONSULTANCY_DIRECT_MAX_PCT,
        "zones": ZONES.iter().map(|z| json!({"zone": z.zone, "no": z.no, "provinces": z.provinces,
                                              "index": z.index, "codes": z.codes})).collect::<Vec<_>>(),
        "province_zone": province_zone,
        "provinces": PROVINCES.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
        "sections": SECTIONS.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
    })
}

/// `approval_level(value, settings)`: who approves a price of this size.
pub fn approval_level(value: Option<f64>, settings: Option<&Rec>) -> String {
    let Some(value) = value.filter(|v| *v != 0.0) else {
        return String::new();
    };
    let limits = approval_limits(settings);
    for (limit, level) in &limits {
        match limit {
            None => return level.clone(),
            Some(l) if value < *l => return level.clone(),
            _ => {}
        }
    }
    limits.last().map(|l| l.1.clone()).unwrap_or_default()
}

// --------------------------------------------------------------------------- A.1.3 difficulty

/// One line of the difficulty scoring.
#[derive(Debug, Clone)]
pub struct DiffLine {
    pub key: Value,
    pub factor: Value,
    pub weight: f64,
    pub score: Option<f64>,
    pub note: Value,
}

#[derive(Debug, Clone)]
pub struct Difficulty {
    pub score: Option<f64>,
    pub index: Option<i64>,
    pub scored: usize,
    pub total: usize,
    pub lines: Vec<DiffLine>,
}

fn clamp_score(x: f64) -> f64 {
    x.clamp(1.0, 5.0)
}

/// `difficulty(rows, factors, zone)`: weighted average of the scores (1–5) and the index, the
/// average rounded half up. The zone factor takes the index of the region zone when known.
pub fn difficulty(rows_in: &[&Rec], factors: &[Factor], zone: &str) -> Difficulty {
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, r) in rows_in.iter().enumerate() {
        if truthy(r, "key") {
            by_key.insert(text(r, "key"), i);
        }
    }
    for (i, r) in rows_in.iter().enumerate() {
        by_name.insert(py::strip(&text(r, "factor")).to_lowercase(), i);
    }
    let mut lines: Vec<DiffLine> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for f in factors {
        let found = by_key
            .get(&f.key)
            .or_else(|| by_name.get(&f.factor.to_lowercase()))
            .copied();
        if let Some(i) = found {
            seen.insert(i);
        }
        let row = found.map(|i| rows_in[i]);
        let mut score = row.and_then(|r| num_of(r, "score"));
        if f.key == "zone" {
            if let Some(index) = zone_index(zone) {
                score = Some(index as f64);
            }
        }
        lines.push(DiffLine {
            key: json!(f.key),
            factor: json!(f.factor),
            weight: f.weight,
            score: score.map(clamp_score),
            note: or_empty(row.and_then(|r| r.get("note"))),
        });
    }
    // Rows of factors no longer in the company list keep counting with weight 1.
    for (i, r) in rows_in.iter().enumerate() {
        if seen.contains(&i) {
            continue;
        }
        if let Some(score) = num_of(r, "score") {
            let factor = if truthy(r, "factor") {
                get_or_null(r, "factor")
            } else {
                or_empty(r.get("key"))
            };
            lines.push(DiffLine {
                key: or_empty(r.get("key")),
                factor,
                weight: 1.0,
                score: Some(clamp_score(score)),
                note: or_empty(r.get("note")),
            });
        }
    }
    let scored: Vec<&DiffLine> = lines
        .iter()
        .filter(|x| x.score.is_some() && x.weight > 0.0)
        .collect();
    let total_w = py_sum(&scored.iter().map(|x| x.weight).collect::<Vec<_>>());
    if !scored.iter().any(|x| x.key != json!("zone")) || total_w <= 0.0 {
        return Difficulty {
            score: None,
            index: None,
            scored: 0,
            total: factors.len(),
            lines,
        };
    }
    let weighted: Vec<f64> = scored
        .iter()
        .map(|x| x.weight * x.score.unwrap_or(0.0))
        .collect();
    let avg = py_round(py_sum(&weighted) / total_w, 6);
    let index = ((avg + 0.5).floor() as i64).clamp(1, 5);
    Difficulty {
        score: Some((avg * 100.0 + 0.5).floor() / 100.0),
        index: Some(index),
        scored: scored.len(),
        total: factors.len(),
        lines,
    }
}

// --------------------------------------------------------------------------- A.1.1 / A.1.4 PBD

/// `_units`: quantity × days (days empty = 1).
fn units(row: &Rec) -> f64 {
    let days = num_of(row, "days");
    num_of(row, "qty").unwrap_or(0.0) * days.unwrap_or(1.0)
}

fn rate_of<'a>(rates: &'a HashMap<String, Rec>, row: &Rec) -> Option<&'a Rec> {
    rates.get(&text(row, "rate_id")).filter(|r| !r.is_empty())
}

/// `float(x)` of a stored value Python converts without fail (`num(x)` is not `None`).
fn float_of(value: Option<&Value>) -> f64 {
    num(value).unwrap_or(0.0)
}

/// Checks, result values `(label, value, unit)` and notes of a government cost reference.
type GovReference = (Vec<Value>, Vec<(String, Value, String)>, Vec<String>);

/// Checks, result values and notes of the PBD against the government cost references.
fn government_reference(
    record: &Rec,
    abp: f64,
    markup: f64,
    bid: f64,
    labour: f64,
    client: Option<&Rec>,
) -> GovReference {
    let mut checks = Vec::new();
    let mut values: Vec<(String, Value, String)> = Vec::new();
    let mut notes = Vec::new();
    let indirect = if abp != 0.0 {
        pct(markup, abp, 2)
    } else {
        None
    };
    if is(record, "cost_reference", "ahsp") {
        values.push((
            "Risk premium and margin (% of the ABP)".into(),
            opt(indirect),
            "%".into(),
        ));
        let with15 = (abp != 0.0).then(|| idr(abp * (1.0 + AHSP_INDIRECT_MAX_PCT / 100.0)));
        values.push((
            "ABP + 15% indirect cost (AHSP reference)".into(),
            opt_int(with15),
            "Rp".into(),
        ));
        match indirect {
            Some(p) if p > AHSP_INDIRECT_MAX_PCT => checks.push(check(
                "warn",
                "Risk premium and margin come to {pct}% of the ABP, above the 10–15% indirect cost (overhead and profit) \
                 on direct cost that owner's estimates use under Permen PUPR 8/2023 Art. 11(3): the bid may exceed the HPS.",
                vec![("pct", float(p))],
            )),
            Some(p) if p < AHSP_INDIRECT_MIN_PCT => checks.push(check(
                "info",
                "Risk premium and margin come to {pct}% of the ABP, below the 10–15% indirect cost of Permen PUPR 8/2023 Art. 11(3).",
                vec![("pct", float(p))],
            )),
            _ => {}
        }
        notes.push(
            "AHSP reference: Permen PUPR 8/2023 Art. 11(3) sets indirect cost (overhead and profit) at 10–15% of the direct cost \
             for owner's estimates of construction work financed by the state; the ABP here also holds costs AHSP counts as overhead."
                .to_string(),
        );
    } else if is(record, "cost_reference", "consultancy") {
        let share = if bid != 0.0 {
            pct(abp - labour, bid, 2)
        } else {
            None
        };
        values.push((
            "Non-personnel cost (% of the bid price)".into(),
            opt(share),
            "%".into(),
        ));
        if labour == 0.0 {
            checks.push(check(
                "info",
                "Add the personnel (labour) lines: consultancy prices are built from personnel billing rates and direct costs.",
                vec![],
            ));
        }
        if let Some(s) = share.filter(|s| *s > CONSULTANCY_DIRECT_MAX_PCT) {
            checks.push(check(
                "info",
                "Non-personnel cost is {pct}% of the bid price. Consultancy guidance (INKINDO 2025, after LKPP Reg. 12/2021) \
                 expects at most 40% for most work, except survey, measurement and mapping work where direct cost dominates: \
                 explain the share in the proposal.",
                vec![("pct", float(s))],
            ));
        }
        notes.push(
            "Consultancy reference: billing rate = basic salary + social charges + overhead + profit (INKINDO 2025); \
             expert pay not below Kepmen PU 33/KPTS/M/2025; direct cost normally at most 40% of the contract value excl. VAT."
                .to_string(),
        );
    } else if client.is_some_and(|c| is(c, "type", "government")) {
        checks.push(check(
            "info",
            "Government client: choose the government cost reference to check the price against the AHSP or consultancy rules.",
            vec![],
        ));
    }
    (checks, values, notes)
}

/// `float(record.get("rounding") or 1000)`.
fn rounding_step(record: &Rec) -> AppResult<f64> {
    match record.get("rounding") {
        Some(v) if py::truthy(v) => match v {
            Value::Bool(_) => Ok(1.0),
            Value::Number(n) => Ok(n.as_f64().unwrap_or(1000.0)),
            Value::String(s) => parse_py_float(s).ok_or_else(|| {
                AppError::Internal(format!(
                    "could not convert string to float: {}",
                    py::repr_str(s)
                ))
            }),
            _ => Err(AppError::Internal(
                "float() argument must be a string or a real number".into(),
            )),
        },
        _ => Ok(1000.0),
    }
}

/// `pbd_compute`: the PBD figures, checks and calculation sheet, on every save.
pub fn pbd_compute(
    record: &mut Rec,
    rates: &HashMap<String, Rec>,
    settings: Option<&Rec>,
    project: Option<&Rec>,
    client: Option<&Rec>,
) -> AppResult<()> {
    let c = cfg(settings);
    if let Some(project) = non_empty(project) {
        record.insert("client_id".into(), or_empty(project.get("client_id")));
        if !truthy(record, "province") && truthy(project, "province") {
            record.insert("province".into(), get_or_null(project, "province"));
        }
        if !truthy(record, "location") && truthy(project, "location") {
            record.insert("location".into(), get_or_null(project, "location"));
        }
    }
    if !truthy(record, "zone") {
        if let Some(zone) = record
            .get("province")
            .and_then(Value::as_str)
            .and_then(province_zone)
        {
            record.insert("zone".into(), json!(zone));
        }
    }
    if is(record, "scope", "full") && !truthy(record, "services") {
        record.insert(
            "services".into(),
            json!(["geotechnical", "topography", "laboratory"]),
        );
    }

    let zone = text(record, "zone");
    let diff = difficulty(&rows(record, "difficulty"), &c.factors, &zone);
    record.insert(
        "difficulty".into(),
        Value::Array(
            diff.lines
                .iter()
                .map(|x| json!({"key": x.key, "factor": x.factor, "score": opt(x.score), "note": x.note}))
                .collect(),
        ),
    );
    record.insert("difficulty_score".into(), opt(diff.score));
    record.insert("difficulty_index".into(), json!(diff.index));
    let table_pct = diff.index.and_then(|i| premium_of(settings, i));
    let override_ = num_of(record, "risk_pct_override");
    let risk_pct = override_.or(table_pct);
    record.insert("risk_premium_pct".into(), opt(risk_pct));
    if num_of(record, "margin_pct").is_none() {
        record.insert("margin_pct".into(), float(c.default_margin_pct));
    }
    let margin_pct = float_of(record.get("margin_pct"));
    let mut checks: Vec<Value> = Vec::new();

    // Budget lines: a line from the price list without a unit cost takes the rate's HPJ.
    let mut groups: HashMap<String, f64> = HashMap::new();
    let mut line_rows: Vec<Vec<Value>> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let (mut abp, mut min_price, mut list_value) = (0.0f64, 0.0f64, 0.0f64);
    if let Some(Value::Array(costs)) = record.get_mut("costs") {
        for row in costs.iter_mut().filter_map(Value::as_object_mut) {
            let rate = rate_of(rates, row);
            if let Some(rate) = rate {
                if num_of(row, "unit_cost").is_none() && num_of(rate, "cost_unit").is_some() {
                    row.insert("unit_cost".into(), get_or_null(rate, "cost_unit"));
                }
            }
            let mut unit_cost = num_of(row, "unit_cost");
            let n_units = units(row);
            if unit_cost.is_none() {
                let label = match rate.and_then(|r| r.get("code")).filter(|v| py::truthy(v)) {
                    Some(code) => py::str_of(code),
                    None => match row.get("description").filter(|v| py::truthy(v)) {
                        Some(d) => py::str_of(d),
                        None => "?".into(),
                    },
                };
                missing.push(label);
                unit_cost = Some(0.0);
            }
            let unit_cost = unit_cost.unwrap_or(0.0);
            let amount = n_units * unit_cost;
            abp += amount;
            let section = match row.get("section") {
                Some(v) if py::truthy(v) => py::str_of(v),
                _ => "other".into(),
            };
            *groups.entry(section.clone()).or_insert(0.0) += amount;
            match rate
                .and_then(|r| num_of(r, "min_price"))
                .filter(|x| *x != 0.0)
            {
                Some(mp) => min_price += n_units * mp,
                None => min_price += amount,
            }
            if let Some(price) = rate.and_then(|r| num_of(r, "price")).filter(|x| *x != 0.0) {
                list_value += n_units * price;
            }
            line_rows.push(vec![
                json!(section_label(&section)),
                or_empty(row.get("description")),
                opt(num_of(row, "qty")),
                opt(num_of(row, "days")),
                or_empty(row.get("unit")),
                int_value(idr(unit_cost)),
                int_value(idr(amount)),
            ]);
        }
    }

    let abp_i = idr(abp);
    let r = risk_pct.unwrap_or(0.0);
    let risk_amount = idr(abp * r / 100.0);
    let margin_amount = idr(abp * margin_pct / 100.0);
    let raw = abp_i + risk_amount + margin_amount;
    let step = rounding_step(record)?;
    // A step that is not positive keeps the sum itself (a Python int).
    let (bid, bid_is_int) = if raw > 0.0 {
        if step > 0.0 {
            (round_up(raw, step), false)
        } else {
            (raw, true)
        }
    } else {
        (0.0, false)
    };
    let tax_pct = num_of(record, "tax_pct").unwrap_or(11.0);
    let vat = idr(bid * tax_pct / 100.0);
    let ratio = pct(abp_i, bid, 2);
    let updates = [
        ("abp", float(abp_i)),
        ("risk_amount", float(risk_amount)),
        ("margin_amount", float(margin_amount)),
        (
            "bid_price",
            if bid_is_int {
                int_value(bid)
            } else {
                float(bid)
            },
        ),
        ("bid_with_vat", float(bid + vat)),
        ("min_client_price", float(idr(min_price))),
        (
            "price_list_value",
            if list_value != 0.0 {
                float(idr(list_value))
            } else {
                Value::Null
            },
        ),
        ("cost_ratio_pct", opt(ratio)),
        ("max_cost_ratio_pct", float(c.max_cost_ratio_pct)),
        ("approval_level", json!(approval_level(Some(bid), settings))),
    ];
    for (k, v) in updates {
        record.insert(k.into(), v);
    }

    match diff.index {
        None => checks.push(check(
            "warn",
            "Score the difficulty factors to set the risk premium.",
            vec![],
        )),
        Some(_) if diff.scored < diff.total => checks.push(check(
            "info",
            "{n} of {total} difficulty factors are scored.",
            vec![("n", json!(diff.scored)), ("total", json!(diff.total))],
        )),
        _ => {}
    }
    if let (Some(o), Some(t)) = (override_, table_pct) {
        if (o - t).abs() > 1e-9 {
            checks.push(check(
                "info",
                "The risk premium was set by the committee at {set}% instead of {table}% from the difficulty index.",
                vec![("set", float(o)), ("table", float(t))],
            ));
        }
    }
    let costs_truthy = truthy(record, "costs");
    if !costs_truthy {
        checks.push(check("warn", "Add the cost budget lines.", vec![]));
    }
    if !missing.is_empty() {
        let shown: Vec<&str> = missing.iter().take(8).map(String::as_str).collect();
        checks.push(check(
            "warn",
            "No unit cost for: {items}. Enter it, or complete the rate build-up in the price list.",
            vec![("items", json!(shown.join(", ")))],
        ));
    }
    if bid != 0.0 && bid < min_price - 0.5 {
        checks.push(check(
            "error",
            "The bid price is below the minimum client price.",
            vec![],
        ));
    }
    if let Some(ratio) = ratio.filter(|x| *x > c.max_cost_ratio_pct) {
        checks.push(check(
            "warn",
            "The cost ratio ABP/revenue of {ratio}% is above the company maximum of {max}%.",
            vec![
                ("ratio", float(ratio)),
                ("max", float(c.max_cost_ratio_pct)),
            ],
        ));
    }
    if costs_truthy {
        let has_mob = match record.get("costs") {
            Some(Value::Array(items)) => items.iter().any(|c| {
                let section = c
                    .as_object()
                    .and_then(|c| c.get("section"))
                    .map(py::str_of)
                    .unwrap_or_else(|| "None".into());
                MOB_SECTIONS.contains(&section.as_str())
            }),
            _ => false,
        };
        if !has_mob {
            checks.push(check(
                "info",
                "No mobilisation or demobilisation line: the quotation must state that it is excluded.",
                vec![],
            ));
        }
    }
    if num_of(record, "duration_weeks").is_none_or(|x| x == 0.0) {
        checks.push(check(
            "info",
            "Enter the duration in weeks; the weekly work plan is checked against it.",
            vec![],
        ));
    }
    let labour = groups.get("labour").copied().unwrap_or(0.0);
    let (gov_checks, gov_values, gov_notes) = government_reference(
        record,
        abp_i,
        risk_amount + margin_amount,
        bid,
        labour,
        client,
    );
    checks.extend(gov_checks);
    let indirect = if abp_i != 0.0 {
        pct(risk_amount + margin_amount, abp_i, 2)
    } else {
        None
    };
    record.insert("indirect_pct".into(), opt(indirect));
    record.insert("checks".into(), Value::Array(checks));

    let group_rows: Vec<Vec<Value>> = SECTIONS
        .iter()
        .filter_map(|(key, label)| {
            groups.get(*key).map(|amount| {
                let share = pct(*amount, abp, 2).filter(|x| *x != 0.0).unwrap_or(0.0);
                vec![json!(label), int_value(idr(*amount)), float(share)]
            })
        })
        .collect();
    let build: Vec<Vec<Value>> = vec![
        vec![
            json!("Total project cost budget (ABP)"),
            Value::Null,
            int_value(abp_i),
        ],
        vec![json!("Risk premium"), float(r), int_value(risk_amount)],
        vec![json!("Margin"), float(margin_pct), int_value(margin_amount)],
        vec![
            json!("Bid price before rounding"),
            Value::Null,
            int_value(raw),
        ],
        vec![json!("Rounding"), Value::Null, int_value(idr(bid - raw))],
        vec![
            json!("Bid price (excl. VAT)"),
            Value::Null,
            int_value(idr(bid)),
        ],
        vec![json!("VAT"), float(tax_pct), int_value(vat)],
        vec![
            json!("Bid price incl. VAT"),
            Value::Null,
            int_value(idr(bid + vat)),
        ],
    ];
    let diff_rows: Vec<Vec<Value>> = diff
        .lines
        .iter()
        .map(|x| {
            vec![
                x.factor.clone(),
                float(x.weight),
                opt(x.score),
                x.note.clone(),
            ]
        })
        .collect();
    let mut values = vec![
        item("Total project cost budget (ABP)", int_value(abp_i), "Rp"),
        item("Risk premium amount", int_value(risk_amount), "Rp"),
        item("Margin amount", int_value(margin_amount), "Rp"),
        item("Bid price (excl. VAT)", int_value(idr(bid)), "Rp"),
        item("Bid price incl. VAT", int_value(idr(bid + vat)), "Rp"),
        item("Minimum client price", int_value(idr(min_price)), "Rp"),
        item(
            "Price-list value of the work items",
            if list_value != 0.0 {
                int_value(idr(list_value))
            } else {
                Value::Null
            },
            "Rp",
        ),
        item("Difficulty score (weighted average)", opt(diff.score), ""),
        item(
            "Duration (weeks)",
            opt(num_of(record, "duration_weeks")),
            "",
        ),
    ];
    values.extend(gov_values.into_iter().map(|(l, v, u)| item(l, v, u)));
    let mut notes: Vec<String> = [
        "ABP = Σ quantity × days × unit cost; lines from the price list take the unit cost (HPJ) of the rate build-up.",
        "Risk premium and margin are percentages of the ABP; bid price = ABP + risk premium + margin, rounded up.",
        "Minimum client price = lines from the price list at their minimum selling price, other lines at cost.",
        "Difficulty index = weighted average of the factor scores, rounded half up; the region zone scores itself.",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    notes.extend(gov_notes);
    let calc = Calc {
        summary: vec![
            item("Difficulty index", json!(diff.index), ""),
            item("Risk premium", opt(risk_pct), "%"),
            item("Margin", float(margin_pct), "%"),
            item("Cost ratio ABP/revenue", opt(ratio), "%"),
        ],
        values,
        tables: vec![
            table(
                "Price build-up",
                &["Item", "Rate (%)", "Amount (IDR)"],
                build,
                None,
                None,
            ),
            table(
                "Cost budget by group",
                &["Cost group", "Amount (IDR)", "Share (%)"],
                group_rows,
                None,
                None,
            ),
            table(
                "Cost budget lines",
                &[
                    "Cost group",
                    "Description",
                    "Quantity",
                    "Days",
                    "Unit",
                    "Unit cost (IDR)",
                    "Amount (IDR)",
                ],
                line_rows,
                Some(&["Description", "Amount (IDR)"]),
                None,
            ),
            table(
                "Difficulty factors",
                &["Factor", "Weight", "Score", "Note"],
                diff_rows,
                Some(&["Factor", "Score"]),
                None,
            ),
        ],
        charts: vec![],
        notes,
        method: "Pricing & Budgeting Decision (blueprint A.1.1, A.1.3, A.1.4)".into(),
        lab: None,
    };
    record.insert("result".into(), calc.to_value());
    Ok(())
}

/// `quotation_from_pbd`: conversion to client rates (A.1.5), the quotation data of a PBD.
///
/// Each price-list line becomes an item at its unit cost × (1 + risk + margin), rounded up to
/// 1,000 and never below the rate's minimum selling price. With "spread" the project costs that
/// are not work items are spread over the work items in proportion to their cost; mobilisation
/// and demobilisation stay separate items. With "separate" every budget line is its own item.
pub fn quotation_from_pbd(
    pbd: &Rec,
    rates: &HashMap<String, Rec>,
    client: Option<&Rec>,
    today_: &str,
) -> AppResult<Rec> {
    let k = 1.0
        + num_of(pbd, "risk_premium_pct").unwrap_or(0.0) / 100.0
        + num_of(pbd, "margin_pct").unwrap_or(0.0) / 100.0;
    let lines: Vec<&Rec> = rows(pbd, "costs")
        .into_iter()
        .filter(|r| units(r) > 0.0)
        .collect();
    if lines.is_empty() {
        return Err(commercial("The PBD has no cost lines to convert"));
    }
    if lines.iter().any(|r| num_of(r, "unit_cost").is_none()) {
        return Err(commercial(
            "Every cost line needs a unit cost before the conversion",
        ));
    }
    let is_mob = |r: &Rec| {
        let section = r
            .get("section")
            .map(py::str_of)
            .unwrap_or_else(|| "None".into());
        MOB_SECTIONS.contains(&section.as_str())
    };
    let is_work = |r: &Rec| rate_of(rates, r).is_some() && !is_mob(r);
    let work: Vec<&Rec> = lines.iter().copied().filter(|r| is_work(r)).collect();
    let mob: Vec<&Rec> = lines.iter().copied().filter(|r| is_mob(r)).collect();
    let other: Vec<&Rec> = lines
        .iter()
        .copied()
        .filter(|r| !is_work(r) && !is_mob(r))
        .collect();
    let cost = |r: &Rec| units(r) * float_of(r.get("unit_cost"));
    let work_cost = py_sum(&work.iter().map(|r| cost(r)).collect::<Vec<_>>());
    let separate = matches!(pbd.get("conversion"), Some(Value::String(s)) if s == "separate");
    let spread = !separate && work_cost > 0.0;
    let loading = 1.0
        + if spread {
            py_sum(&other.iter().map(|r| cost(r)).collect::<Vec<_>>()) / work_cost
        } else {
            0.0
        };
    let make = |r: &Rec, factor: f64| -> Value {
        let rate = rate_of(rates, r);
        let mut price = round_up(float_of(r.get("unit_cost")) * factor * k, 1000.0);
        if let Some(mp) = rate
            .and_then(|x| num_of(x, "min_price"))
            .filter(|x| *x != 0.0)
        {
            if mp > price {
                price = mp;
            }
        }
        let pick = |key: &str, default: &str| -> Value {
            match r.get(key).filter(|v| py::truthy(v)) {
                Some(v) => v.clone(),
                None => match rate.and_then(|x| x.get(key)).filter(|v| py::truthy(v)) {
                    Some(v) => v.clone(),
                    None => json!(default),
                },
            }
        };
        json!({
            "rate_id": rate.map_or(json!(""), |x| get_or_null(x, "id")),
            "description": pick("description", ""),
            "unit": pick("unit", "ls"),
            "qty": float(py_round(units(r), 6)),
            "unit_price": float(price),
        })
    };
    let mut items: Vec<Value> = if spread {
        work.iter().map(|r| make(r, loading)).collect()
    } else {
        work.iter()
            .chain(other.iter())
            .map(|r| make(r, 1.0))
            .collect()
    };
    items.extend(mob.iter().map(|r| make(r, 1.0)));
    let start = parse_date_str(Some(today_)).unwrap_or_else(today);
    let valid = add_days(start, 30)?;
    let tax = match num_of(pbd, "tax_pct") {
        Some(t) => float(t),
        None => json!(11),
    };
    let tier = match client.and_then(|c| c.get("pricing_tier")) {
        Some(v) if py::truthy(v) => v.clone(),
        _ => json!("client"),
    };
    let out = json!({
        "project_id": get_or_null(pbd, "project_id"), "pbd_id": get_or_null(pbd, "id"), "date": today_,
        "valid_until": iso(valid), "status": "draft", "price_tier": tier, "items": items,
        "discount_pct": 0, "tax_pct": tax,
        "mob_demob": if mob.is_empty() { "excluded" } else { "included" },
        "notes": "",
    });
    Ok(match out {
        Value::Object(m) => m,
        _ => Rec::new(),
    })
}

// --------------------------------------------------------------------------- A.1.2 client decision

/// `client_decision_compute`: figures taken over from the PBD and the checks of the decision.
pub fn client_decision_compute(
    record: &mut Rec,
    pbd: Option<&Rec>,
    project: Option<&Rec>,
    settings: Option<&Rec>,
) -> AppResult<()> {
    let mut checks: Vec<Value> = Vec::new();
    let keys = [
        ("proposed_price", "bid_price"),
        ("price_min", "min_client_price"),
        ("difficulty_index", "difficulty_index"),
        ("risk_premium_pct", "risk_premium_pct"),
        ("zone", "zone"),
    ];
    if let Some(pbd) = non_empty(pbd) {
        for (key, src) in keys {
            record.insert(key.into(), get_or_null(pbd, src));
        }
        if !truthy(record, "location") && truthy(pbd, "location") {
            record.insert("location".into(), get_or_null(pbd, "location"));
        }
        if !truthy(record, "procurement") && truthy(pbd, "procurement") {
            record.insert("procurement".into(), get_or_null(pbd, "procurement"));
        }
        if !is(pbd, "wf_status", "approved") {
            checks.push(check("warn", "The PBD is not approved yet.", vec![]));
        }
    } else {
        for (key, _) in keys {
            record.insert(key.into(), Value::Null);
        }
        checks.push(check(
            "info",
            "Link the PBD to take over the proposed price, the minimum price and the difficulty index.",
            vec![],
        ));
    }
    if let Some(project) = non_empty(project) {
        record.insert("client_id".into(), or_empty(project.get("client_id")));
    }
    let decided = num_of(record, "decided_price");
    let floor = num_of(record, "price_min");
    if let (Some(d), Some(f)) = (decided, floor.filter(|f| *f != 0.0)) {
        if d < f - 0.5 {
            return Err(commercial(
                "The decided offer price is below the minimum client price",
            ));
        }
    }
    let ceiling = num_of(record, "price_max");
    if let (Some(d), Some(c)) = (decided, ceiling.filter(|c| *c != 0.0)) {
        if d > c + 0.5 {
            checks.push(check(
                "warn",
                "The decided offer price is above the highest price (owner's estimate).",
                vec![],
            ));
        }
    }
    if decided.is_none() {
        checks.push(check("info", "Enter the decided offer price.", vec![]));
    }
    let (start, end) = (
        parse_date(record.get("start_date")),
        parse_date(record.get("end_date")),
    );
    if let (Some(s), Some(e)) = (start, end) {
        if e < s {
            return Err(commercial("The end date is before the start date"));
        }
    }
    let price = decided.or_else(|| num_of(record, "proposed_price"));
    let terms: Vec<Rec> = rows(record, "payment_terms").into_iter().cloned().collect();
    let percents: Vec<Option<f64>> = terms.iter().map(|t| num_of(t, "percent")).collect();
    let (total, total_float) = sum_or_zero(&percents);
    if !terms.is_empty() && (total - 100.0).abs() > 0.01 {
        let shown = if total_float {
            float(py_round(total, 2))
        } else {
            json!(0)
        };
        checks.push(check(
            "warn",
            "The payment terms add up to {total}%, not 100%.",
            vec![("total", shown)],
        ));
    }
    record.insert(
        "approval_level".into(),
        json!(approval_level(price, settings)),
    );
    record.insert("checks".into(), Value::Array(checks));
    let term_rows: Vec<Vec<Value>> = terms
        .iter()
        .map(|t| {
            let p = num_of(t, "percent");
            vec![
                or_empty(t.get("name")),
                opt(p),
                int_value(idr(price.unwrap_or(0.0) * p.unwrap_or(0.0) / 100.0)),
                or_empty(t.get("condition")),
            ]
        })
        .collect();
    let tables = if term_rows.is_empty() {
        vec![]
    } else {
        vec![table(
            "Payment terms",
            &["Term", "Share (%)", "Amount (IDR)", "Due when"],
            term_rows,
            Some(&["Term", "Amount (IDR)"]),
            None,
        )]
    };
    let calc = Calc {
        values: vec![
            item("Decided offer price", opt(decided), "Rp"),
            item(
                "Proposed price (PBD)",
                opt(num_of(record, "proposed_price")),
                "Rp",
            ),
            item("Minimum client price", opt(floor), "Rp"),
            item("Highest price (owner's estimate)", opt(ceiling), "Rp"),
        ],
        tables,
        method: "Client decision (blueprint A.1.2)".into(),
        ..Default::default()
    };
    record.insert("result".into(), calc.to_value());
    Ok(())
}

// --------------------------------------------------------------------------- A.1.6 work plan

fn ratio3(a: f64, b: f64) -> Option<f64> {
    (b > 0.0).then(|| py_round(a / b, 3))
}

/// Earned value figures at the reporting week (PMI / ANSI-EIA-748 terms, IDR); money as
/// Python ints held in f64.
#[derive(Debug, Clone, PartialEq)]
pub struct Evm {
    pub bac: f64,
    pub pv: f64,
    pub ev: f64,
    pub ac: f64,
    pub cv: f64,
    pub sv: f64,
    pub cpi: Option<f64>,
    pub spi: Option<f64>,
    pub eac: Option<f64>,
    pub etc: Option<f64>,
    pub vac: Option<f64>,
    pub eac_atypical: f64,
    pub eac_composite: Option<f64>,
    pub tcpi: Option<f64>,
    pub pct_complete: f64,
    pub pct_spent: Option<f64>,
    pub checks: Vec<Value>,
}

impl Evm {
    /// The values stored on the work plan (`EVM_FIELDS`).
    fn fields(&self) -> [(&'static str, Value); 12] {
        [
            ("bac", int_value(self.bac)),
            ("pv", int_value(self.pv)),
            ("ev", int_value(self.ev)),
            ("ac", int_value(self.ac)),
            ("cv", int_value(self.cv)),
            ("sv", int_value(self.sv)),
            ("cpi", opt(self.cpi)),
            ("spi", opt(self.spi)),
            ("eac", opt_int(self.eac)),
            ("etc", opt_int(self.etc)),
            ("vac", opt_int(self.vac)),
            ("tcpi", opt(self.tcpi)),
        ]
    }
}

pub const EVM_FIELDS: [&str; 12] = [
    "bac", "pv", "ev", "ac", "cv", "sv", "cpi", "spi", "eac", "etc", "vac", "tcpi",
];

const EVM_NOTES: [&str; 3] = [
    "Earned value: PV = BAC × planned progress to date, EV = BAC × actual progress to date, AC = realised cost to date.",
    "CPI = EV / AC and SPI = EV / PV: above 1 is favourable, below 1 unfavourable. EAC = BAC / CPI assumes the cost efficiency so far continues.",
    "TCPI = (BAC − EV) / (BAC − AC): the cost efficiency the remaining work needs to finish within the budget.",
];

/// `earned_value`: BAC = budget at completion; PV = BAC × planned progress to date; EV = BAC ×
/// actual progress to date; AC = realised cost to date. CV = EV − AC, SV = EV − PV, CPI = EV /
/// AC, SPI = EV / PV, EAC = BAC / CPI, ETC = EAC − AC, VAC = BAC − EAC, TCPI = (BAC − EV) / (BAC
/// − AC); also EAC = AC + (BAC − EV) and EAC = AC + (BAC − EV) / (CPI × SPI).
pub fn earned_value(
    bac: f64,
    planned_pct: f64,
    actual_pct: f64,
    ac: f64,
    warning_index: f64,
) -> Evm {
    let (pv, ev) = (bac * planned_pct / 100.0, bac * actual_pct / 100.0);
    let (cpi, spi) = (ratio3(ev, ac), ratio3(ev, pv));
    let eac = (ac > 0.0 && ev > 0.0).then(|| bac / (ev / ac));
    let mut out = Evm {
        bac: idr(bac),
        pv: idr(pv),
        ev: idr(ev),
        ac: idr(ac),
        cv: idr(ev - ac),
        sv: idr(ev - pv),
        cpi,
        spi,
        eac: eac.map(idr),
        etc: eac.map(|e| idr(e - ac)),
        vac: eac.map(|e| idr(bac - e)),
        eac_atypical: idr(ac + bac - ev),
        eac_composite: (ac > 0.0 && ev > 0.0 && pv > 0.0)
            .then(|| idr(ac + (bac - ev) / ((ev / ac) * (ev / pv)))),
        tcpi: ratio3(bac - ev, bac - ac),
        pct_complete: py_round(actual_pct, 2),
        pct_spent: if bac != 0.0 { pct(ac, bac, 2) } else { None },
        checks: Vec::new(),
    };
    let mut checks = Vec::new();
    for (value, name) in [(out.cpi, "CPI"), (out.spi, "SPI")] {
        let Some(value) = value else { continue };
        if value < warning_index {
            let text = if name == "SPI" {
                "{index} {value} is below {limit}."
            } else {
                "{index} {value} is below {limit}: each rupiah spent earned {value} rupiah of budgeted work."
            };
            checks.push(check(
                "warn",
                text,
                vec![
                    ("index", json!(name)),
                    ("value", float(value)),
                    ("limit", float(warning_index)),
                ],
            ));
        } else if value < EVM_WATCH_INDEX {
            checks.push(check(
                "info",
                "{index} {value} is between {limit} and {watch}: watch it.",
                vec![
                    ("index", json!(name)),
                    ("value", float(value)),
                    ("limit", float(warning_index)),
                    ("watch", float(EVM_WATCH_INDEX)),
                ],
            ));
        }
    }
    if let (Some(vac), Some(cpi)) = (out.vac, out.cpi) {
        if vac < 0.0 && cpi < warning_index {
            checks.push(check(
                "warn",
                "At this cost efficiency the work will cost {eac_idr} (EAC = BAC / CPI), {over_idr} over the budget.",
                vec![("eac_idr", opt_int(out.eac)), ("over_idr", int_value(-vac))],
            ));
        }
    }
    if ev < bac - 0.5 && bac - ac <= 0.0 {
        checks.push(check(
            "error",
            "The realised cost has used up the budget (BAC) with {left}% of the work still to do.",
            vec![("left", float(py_round(100.0 - actual_pct, 2)))],
        ));
    } else if let Some(tcpi) = out.tcpi.filter(|t| *t > 2.0 - warning_index) {
        checks.push(check(
            "warn",
            "TCPI {value}: the remaining work must be done {pct}% more cost-efficiently than planned to stay within the budget.",
            vec![
                ("value", float(tcpi)),
                ("pct", float(py_round((tcpi - 1.0) * 100.0, 1))),
            ],
        ));
    }
    out.checks = checks;
    out
}

fn evm_table(evm: &Evm, week: i64, bac_source: &str) -> Value {
    let row = |label: &str, value: Value, unit: &str, formula: &str| {
        vec![json!(label), value, json!(unit), json!(formula)]
    };
    let rows_ = vec![
        row("Reporting week", json!(week), "", ""),
        row(
            "Budget at completion (BAC)",
            int_value(evm.bac),
            "IDR",
            if bac_source == "plan" {
                "Weekly budget plan"
            } else {
                "PBD budget (ABP)"
            },
        ),
        row(
            "Planned value (PV)",
            int_value(evm.pv),
            "IDR",
            "BAC × planned progress",
        ),
        row(
            "Earned value (EV)",
            int_value(evm.ev),
            "IDR",
            "BAC × actual progress",
        ),
        row(
            "Actual cost (AC)",
            int_value(evm.ac),
            "IDR",
            "Realised cost to date",
        ),
        row("Cost variance (CV)", int_value(evm.cv), "IDR", "EV − AC"),
        row(
            "Schedule variance (SV)",
            int_value(evm.sv),
            "IDR",
            "EV − PV",
        ),
        row("Cost performance index (CPI)", opt(evm.cpi), "", "EV / AC"),
        row(
            "Schedule performance index (SPI)",
            opt(evm.spi),
            "",
            "EV / PV",
        ),
        row(
            "Estimate at completion (EAC)",
            opt_int(evm.eac),
            "IDR",
            "BAC / CPI",
        ),
        row(
            "Estimate to complete (ETC)",
            opt_int(evm.etc),
            "IDR",
            "EAC − AC",
        ),
        row(
            "Variance at completion (VAC)",
            opt_int(evm.vac),
            "IDR",
            "BAC − EAC",
        ),
        row(
            "To-complete performance index (TCPI)",
            opt(evm.tcpi),
            "",
            "(BAC − EV) / (BAC − AC)",
        ),
        row(
            "EAC if the overrun does not recur",
            int_value(evm.eac_atypical),
            "IDR",
            "AC + (BAC − EV)",
        ),
        row(
            "EAC with cost and schedule pressure",
            opt_int(evm.eac_composite),
            "IDR",
            "AC + (BAC − EV) / (CPI × SPI)",
        ),
    ];
    table(
        "Earned value at the reporting week",
        &["Indicator", "Value", "Unit", "Formula"],
        rows_,
        Some(&["Indicator", "Value"]),
        Some("Formula"),
    )
}

/// `sum(xs[1:upto + 1])`.
fn cum(xs: &[f64], upto: usize) -> f64 {
    if upto == 0 || xs.len() < 2 {
        return 0.0;
    }
    py_sum(&xs[1..(upto + 1).min(xs.len())])
}

/// `int(num(a.get("end_week")) or a["start_week"])`.
fn end_week(a: &Rec) -> AppResult<i64> {
    match num_of(a, "end_week").filter(|x| *x != 0.0) {
        Some(e) => Ok(e.trunc() as i64),
        None => int_or_crash(a.get("start_week").unwrap_or(&Value::Null)),
    }
}

/// `work_plan_compute`: weekly plan, S-curve, budget drawdown and earned value, on every save.
pub fn work_plan_compute(
    record: &mut Rec,
    pbd: Option<&Rec>,
    settings: Option<&Rec>,
) -> AppResult<()> {
    let c = cfg(settings);
    let acts: Vec<Rec> = rows(record, "activities")
        .into_iter()
        .filter(|a| num_of(a, "start_week").is_some())
        .cloned()
        .collect();
    for a in &acts {
        if let Some(end) = num_of(a, "end_week") {
            if end < float_of(a.get("start_week")) {
                return Err(commercial(
                    "An activity ends before it starts; check the start and end weeks",
                ));
            }
        }
    }
    let mut week_rows: Vec<Rec> = rows(record, "weeks")
        .into_iter()
        .filter(|w| num_of(w, "week").is_some())
        .cloned()
        .collect();
    week_rows.sort_by(|a, b| {
        float_of(a.get("week"))
            .partial_cmp(&float_of(b.get("week")))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut weeks_seen: Vec<i64> = Vec::with_capacity(week_rows.len());
    for w in &week_rows {
        weeks_seen.push(int_or_crash(w.get("week").unwrap_or(&Value::Null))?);
    }
    let distinct: HashSet<i64> = weeks_seen.iter().copied().collect();
    if distinct.len() != weeks_seen.len() {
        return Err(commercial(
            "Each week may appear only once in the weekly rows",
        ));
    }
    let mut starts: Vec<(i64, i64)> = Vec::with_capacity(acts.len());
    for a in &acts {
        let s = int_or_crash(a.get("start_week").unwrap_or(&Value::Null))?;
        starts.push((s, end_week(a)?));
    }
    let n_i = starts
        .iter()
        .map(|(_, e)| *e)
        .chain(weeks_seen.iter().copied())
        .chain([0])
        .max()
        .unwrap_or(0);
    // Weeks are 1–520 in stored plans; anything far beyond is not a plan Python could handle.
    if n_i > 100_000 {
        return Err(AppError::Internal("too many weeks".into()));
    }
    let n = n_i as usize;
    let mut by_week: HashMap<i64, Rec> = HashMap::new();
    for (k, w) in weeks_seen.iter().zip(&week_rows) {
        by_week.insert(*k, w.clone());
    }
    let empty = Rec::new();
    let week = |k: usize| by_week.get(&(k as i64)).unwrap_or(&empty);

    let mut planned = vec![0.0f64; n + 1];
    let plan_source;
    if week_rows.iter().any(|w| num_of(w, "planned_pct").is_some()) {
        // Python fills in dict order: the sorted weekly rows, the last of equal weeks winning.
        for (k, w) in weeks_seen.iter().zip(&week_rows) {
            let i = py_index(planned.len(), *k)
                .ok_or_else(|| AppError::Internal("list index out of range".into()))?;
            planned[i] = num_of(by_week.get(k).unwrap_or(w), "planned_pct")
                .filter(|x| *x != 0.0)
                .unwrap_or(0.0);
        }
        plan_source = "rows";
    } else {
        for (a, (s, e)) in acts.iter().zip(&starts) {
            let weight = num_of(a, "weight_pct").unwrap_or(0.0);
            let span = (e - s + 1) as f64;
            for k in *s..=*e {
                let i = py_index(planned.len(), k)
                    .ok_or_else(|| AppError::Internal("list index out of range".into()))?;
                planned[i] += weight / span;
            }
        }
        plan_source = "gantt";
    }
    let actual: Vec<Option<f64>> = (0..=n).map(|k| num_of(week(k), "actual_pct")).collect();
    let last = (1..=n)
        .filter(|k| actual[*k].is_some() || num_of(week(*k), "realised").is_some())
        .max()
        .unwrap_or(0);
    let col = |name: &str| -> Vec<f64> {
        (0..=n)
            .map(|k| num_of(week(k), name).unwrap_or(0.0))
            .collect()
    };
    let (budget, drawdown, realised) = (col("budget_plan"), col("drawdown"), col("realised"));
    let total_plan = idr(cum(&budget, n));
    let total_draw = idr(cum(&drawdown, n));
    let total_real = idr(cum(&realised, n));
    let planned_to_date = if last > 0 {
        py_round(cum(&planned, last), 2)
    } else {
        0.0
    };
    let actual_to_date = if last > 0 {
        let xs: Vec<f64> = actual[1..=last].iter().map(|a| a.unwrap_or(0.0)).collect();
        py_round(py_sum(&xs), 2)
    } else {
        0.0
    };
    let budget_to_date = idr(cum(&budget, last));

    let pbd_budget = pbd.and_then(|p| num_of(p, "abp"));
    let pbd_weeks = pbd.and_then(|p| num_of(p, "duration_weeks"));
    let revenue = pbd.and_then(|p| num_of(p, "bid_price"));
    let projected = total_plan.max(total_real);
    let ratio = revenue
        .filter(|r| *r != 0.0)
        .and_then(|r| pct(projected, r, 2));
    let mut checks: Vec<Value> = Vec::new();
    let weights: Vec<Option<f64>> = acts.iter().map(|a| num_of(a, "weight_pct")).collect();
    let (weights_sum, weights_float) = sum_or_zero(&weights);
    if !acts.is_empty() && (weights_sum - 100.0).abs() > 0.01 {
        let shown = if weights_float {
            float(py_round(weights_sum, 2))
        } else {
            json!(0)
        };
        checks.push(check(
            "warn",
            "The activity weights add up to {total}%, not 100%.",
            vec![("total", shown)],
        ));
    }
    match pbd {
        None => checks.push(check(
            "info",
            "Link the PBD to check the budget and the duration against it.",
            vec![],
        )),
        Some(pbd) => {
            if let Some(pb) = pbd_budget.filter(|x| *x != 0.0) {
                if (total_plan - pb).abs() > (0.01 * pb).max(1.0) {
                    checks.push(check(
                        "warn",
                        "The weekly budget plan totals {plan_idr}; the PBD budget is {pbd_idr} ({diff}% difference).",
                        vec![
                            ("plan_idr", int_value(total_plan)),
                            ("pbd_idr", float(pb)),
                            ("diff", float(py_round((total_plan - pb) / pb * 100.0, 1))),
                        ],
                    ));
                }
            }
            if let Some(pw) = pbd_weeks.filter(|x| *x != 0.0) {
                if (n as f64) > pw {
                    checks.push(check(
                        "warn",
                        "The plan runs {weeks} weeks, longer than the {pbd_weeks} weeks in the PBD.",
                        vec![("weeks", json!(n)), ("pbd_weeks", json!(trunc_int(pw)))],
                    ));
                }
            }
            if !is(pbd, "wf_status", "approved") {
                checks.push(check("warn", "The PBD is not approved yet.", vec![]));
            }
        }
    }
    if last > 0 && total_real != 0.0 && cum(&realised, last) > budget_to_date + 0.5 {
        checks.push(check(
            "warn",
            "Realised cost to date is above the budget plan to date.",
            vec![],
        ));
    }
    if last > 0 && actual_to_date < planned_to_date - 5.0 {
        checks.push(check(
            "warn",
            "Progress is {dev} percentage points behind plan.",
            vec![("dev", float(py_round(planned_to_date - actual_to_date, 1)))],
        ));
    }
    if let Some(ratio) = ratio.filter(|r| *r > c.max_cost_ratio_pct) {
        checks.push(check(
            "warn",
            "The projected cost ratio ABP/revenue of {ratio}% is above the company maximum of {max}%.",
            vec![("ratio", float(ratio)), ("max", float(c.max_cost_ratio_pct))],
        ));
    }

    // Earned value: BAC is the weekly budget plan, or the PBD budget while no weekly budget is entered.
    let bac = if total_plan > 0.0 {
        total_plan
    } else {
        pbd_budget.unwrap_or(0.0)
    };
    let bac_source = if total_plan > 0.0 {
        "plan"
    } else if bac > 0.0 {
        "pbd"
    } else {
        ""
    };
    let evm = (last > 0 && bac > 0.0).then(|| {
        earned_value(
            bac,
            planned_to_date,
            actual_to_date,
            cum(&realised, last),
            c.evm_warning_index,
        )
    });
    match &evm {
        Some(e) => checks.extend(e.checks.iter().cloned()),
        None if last > 0 => checks.push(check(
            "info",
            "Enter the weekly budget plan, or link the PBD, to calculate the earned value.",
            vec![],
        )),
        None => {}
    }
    match &evm {
        Some(e) => {
            for (k, v) in e.fields() {
                record.insert(k.into(), v);
            }
        }
        None => {
            for k in EVM_FIELDS {
                record.insert(k.into(), Value::Null);
            }
        }
    }
    record.insert(
        "bac_source".into(),
        if evm.is_some() {
            json!(bac_source)
        } else {
            Value::Null
        },
    );
    let n_or_none = if n > 0 { json!(n) } else { Value::Null };
    let last_or_none = if last > 0 { json!(last) } else { Value::Null };
    let updates = [
        ("duration_weeks", n_or_none.clone()),
        ("pbd_budget", opt(pbd_budget)),
        ("pbd_weeks", opt(pbd_weeks)),
        ("revenue", opt(revenue)),
        ("total_plan", float(total_plan)),
        ("total_drawdown", float(total_draw)),
        ("total_realised", float(total_real)),
        ("report_week", last_or_none.clone()),
        ("planned_to_date", float(planned_to_date)),
        ("actual_to_date", float(actual_to_date)),
        (
            "deviation",
            if last > 0 {
                float(py_round(actual_to_date - planned_to_date, 2))
            } else {
                Value::Null
            },
        ),
        ("cost_ratio_pct", opt(ratio)),
        ("checks", Value::Array(checks)),
    ];
    for (k, v) in updates {
        record.insert(k.into(), v);
    }

    let start = parse_date(record.get("start_date"));
    let mut table_rows: Vec<Vec<Value>> = Vec::new();
    let (mut cp, mut ca, mut cb, mut cr, mut cd) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let origin = (0.0, 0.0);
    let (mut s_plan, mut s_act, mut s_budget, mut s_draw, mut s_real) = (
        vec![origin],
        vec![origin],
        vec![origin],
        vec![origin],
        vec![origin],
    );
    let (mut s_pv, mut s_ev, mut s_ac) = (vec![origin], vec![origin], vec![origin]);
    for k in 1..=n {
        let x = k as f64;
        cp += planned[k];
        cb += budget[k];
        cd += drawdown[k];
        s_plan.push((x, cp));
        s_budget.push((x, cb / 1e6));
        s_draw.push((x, cd / 1e6));
        s_pv.push((x, bac * cp / 100.0 / 1e6));
        if k <= last {
            ca += actual[k].unwrap_or(0.0);
            cr += realised[k];
            s_act.push((x, ca));
            s_real.push((x, cr / 1e6));
            s_ev.push((x, bac * ca / 100.0 / 1e6));
            s_ac.push((x, cr / 1e6));
        }
        let starts_on = match start {
            Some(s) => json!(iso(add_days(s, 7 * (k as i64 - 1))?)),
            None => json!(""),
        };
        let done = k <= last;
        table_rows.push(vec![
            json!(k),
            starts_on,
            float(py_round(planned[k], 2)),
            float(py_round(cp, 2)),
            opt(actual[k]),
            if done {
                float(py_round(ca, 2))
            } else {
                Value::Null
            },
            int_value(idr(budget[k])),
            int_value(idr(cb)),
            int_value(idr(drawdown[k])),
            if done {
                int_value(idr(realised[k]))
            } else {
                Value::Null
            },
            if done {
                int_value(idr(cr))
            } else {
                Value::Null
            },
            or_empty(week(k).get("notes")),
        ]);
    }
    let mut gantt: Vec<Vec<Value>> = Vec::new();
    for (a, (s, e)) in acts.iter().zip(&starts) {
        gantt.push(vec![
            or_empty(a.get("activity")),
            json!(s),
            json!(e),
            opt(num_of(a, "weight_pct")),
            opt(num_of(a, "progress_pct")),
        ]);
    }
    let mut tables = vec![
        table(
            "Weekly plan and realisation",
            &[
                "Week",
                "Week starts",
                "Planned (%)",
                "Planned, cumulative (%)",
                "Actual (%)",
                "Actual, cumulative (%)",
                "Budget plan (IDR)",
                "Budget, cumulative (IDR)",
                "Drawdown requested (IDR)",
                "Realised cost (IDR)",
                "Realised, cumulative (IDR)",
                "Notes",
            ],
            table_rows,
            Some(&[
                "Week",
                "Planned, cumulative (%)",
                "Actual, cumulative (%)",
                "Realised cost (IDR)",
            ]),
            Some("Notes"),
        ),
        table(
            "Activities (Gantt)",
            &[
                "Activity",
                "Start week",
                "End week",
                "Weight (%)",
                "Done (%)",
            ],
            gantt,
            None,
            None,
        ),
    ];
    if let Some(e) = &evm {
        tables.push(evm_table(e, last as i64, bac_source));
    }
    let mut charts = Vec::new();
    if n > 0 {
        charts.push(chart(
            "S-curve: planned and actual progress",
            axis("Week", false, false),
            axis("Cumulative progress (%)", false, false),
            vec![
                series_xy("Planned", &s_plan, "line", false),
                series_xy("Actual", if last > 0 { &s_act } else { &[] }, "both", false),
            ],
        ));
        charts.push(chart(
            "Budget and realisation",
            axis("Week", false, false),
            axis("Cumulative cost (IDR million)", false, false),
            vec![
                series_xy("Budget plan", &s_budget, "line", false),
                series_xy(
                    "Drawdown requested",
                    if total_draw != 0.0 { &s_draw } else { &[] },
                    "line",
                    true,
                ),
                series_xy(
                    "Realised cost",
                    if last > 0 { &s_real } else { &[] },
                    "both",
                    false,
                ),
            ],
        ));
    }
    if evm.is_some() {
        charts.push(chart(
            "Earned value: PV, EV and AC",
            axis("Week", false, false),
            axis("Cumulative (IDR million)", false, false),
            vec![
                series_xy("Planned value (PV)", &s_pv, "line", false),
                series_xy("Earned value (EV)", &s_ev, "both", false),
                series_xy("Actual cost (AC)", &s_ac, "both", true),
            ],
        ));
    }
    let mut notes = vec![if plan_source == "gantt" {
        "Planned progress per week is taken from the weekly rows; when none is entered it is spread evenly over the weeks of each activity in the Gantt chart."
    } else {
        "Planned progress per week as entered in the weekly rows."
    }
    .to_string()];
    if evm.is_some() {
        notes.extend(EVM_NOTES.iter().map(|s| (*s).to_string()));
    }
    let calc = Calc {
        summary: vec![
            item(
                "Planned progress to date",
                if last > 0 {
                    float(planned_to_date)
                } else {
                    Value::Null
                },
                "%",
            ),
            item(
                "Actual progress to date",
                if last > 0 {
                    float(actual_to_date)
                } else {
                    Value::Null
                },
                "%",
            ),
            item("Reported up to week", last_or_none, ""),
            item("Cost ratio ABP/revenue", opt(ratio), "%"),
        ],
        values: vec![
            item("Budget plan", int_value(total_plan), "Rp"),
            item(
                "PBD budget (ABP)",
                pbd_budget
                    .filter(|x| *x != 0.0)
                    .map_or(Value::Null, |x| int_value(idr(x))),
                "Rp",
            ),
            item(
                "Budget plan to date",
                if last > 0 {
                    int_value(budget_to_date)
                } else {
                    Value::Null
                },
                "Rp",
            ),
            item("Drawdown requested", int_value(total_draw), "Rp"),
            item("Realised cost", int_value(total_real), "Rp"),
            item("Remaining budget", int_value(total_plan - total_real), "Rp"),
            item("Duration (weeks)", n_or_none, ""),
            item("PBD duration (weeks)", opt(pbd_weeks), ""),
        ],
        tables,
        charts,
        notes,
        method: "Weekly work plan and budget drawdown (blueprint A.1.6); earned value management (PMI, ANSI/EIA-748)".into(),
        lab: None,
    };
    record.insert("result".into(), calc.to_value());
    Ok(())
}

/// Why `weeks_from_gantt` refused the activities.
#[derive(Debug, Clone, PartialEq)]
pub enum GanttError {
    /// `CommercialError` (its text is the answer).
    Commercial(String),
    /// Python's TypeError/ValueError/KeyError: "The activities are not valid".
    Invalid,
}

/// The largest week a Gantt chart may reach (Python tried to allocate any size).
const MAX_GANTT_WEEKS: i64 = 10_000;

/// `weeks_from_gantt`: weekly rows with the planned progress from the Gantt chart and the
/// budget spread in the same proportion (a starting point the site manager adjusts).
pub fn weeks_from_gantt(
    activities: &[Value],
    budget: Option<f64>,
) -> Result<Vec<Value>, GanttError> {
    let acts: Vec<&Rec> = activities
        .iter()
        .filter_map(Value::as_object)
        .filter(|a| num_of(a, "start_week").is_some())
        .collect();
    for a in &acts {
        let start = float_of(a.get("start_week"));
        let end = num_of(a, "end_week").filter(|x| *x != 0.0).unwrap_or(start);
        if end < start {
            return Err(GanttError::Commercial(
                "An activity ends before it starts; check the start and end weeks".into(),
            ));
        }
    }
    let int_of = |v: Option<&Value>| py_int(v.unwrap_or(&Value::Null)).ok_or(GanttError::Invalid);
    let end_of = |a: &Rec| match num_of(a, "end_week").filter(|x| *x != 0.0) {
        Some(e) => Ok(e.trunc() as i64),
        None => int_of(a.get("start_week")),
    };
    let mut last: i64 = 0;
    for a in &acts {
        last = last.max(end_of(a)?);
    }
    if last > MAX_GANTT_WEEKS {
        return Err(GanttError::Invalid);
    }
    let mut weekly = vec![0.0f64; last as usize];
    for a in &acts {
        let (s, e) = (int_of(a.get("start_week"))?, end_of(a)?);
        let weight = num_of(a, "weight_pct").unwrap_or(0.0);
        let span = (e - s + 1) as f64;
        for k in s..=e {
            let i = py_index(weekly.len(), k - 1).ok_or(GanttError::Invalid)?;
            weekly[i] += weight / span;
        }
    }
    let sum_weekly = py_sum(&weekly);
    let total = if sum_weekly != 0.0 { sum_weekly } else { 1.0 };
    let mut shares: Vec<f64> = weekly.iter().map(|p| py_round(*p, 2)).collect();
    let budget = budget.filter(|b| *b != 0.0);
    let mut money: Vec<f64> = match budget {
        Some(b) => weekly.iter().map(|p| idr(b * p / total)).collect(),
        None => Vec::new(),
    };
    if let Some(last_share) = shares.len().checked_sub(1) {
        // Rounding differences go into the last week so the rows add up exactly.
        shares[last_share] = py_round(sum_weekly - py_sum(&shares[..last_share]), 2);
        if let Some(b) = budget {
            money[last_share] = idr(b - py_sum(&money[..last_share]));
        }
    }
    Ok(shares
        .iter()
        .enumerate()
        .map(|(i, share)| {
            json!({
                "week": i + 1,
                "planned_pct": float(*share),
                "budget_plan": if budget.is_some() { float(money[i]) } else { Value::Null },
            })
        })
        .collect())
}

// --------------------------------------------------------------------------- A.1.9 guarantees

/// `guarantee_compute`: direction, beneficiary, amounts and expiry of a guarantee request.
pub fn guarantee_compute(
    record: &mut Rec,
    contract: Option<&Rec>,
    client: Option<&Rec>,
    settings: Option<&Rec>,
    today_: Option<&str>,
) -> AppResult<()> {
    let c = cfg(settings);
    if !truthy(record, "direction") {
        // The company asks clients for an SKBDN as payment security; bank guarantees are issued for the client.
        let direction = if is(record, "type", "skbdn") {
            "received"
        } else {
            "issued"
        };
        record.insert("direction".into(), json!(direction));
    }
    if !truthy(record, "beneficiary") {
        if let (true, Some(client)) = (is(record, "direction", "issued"), non_empty(client)) {
            record.insert("beneficiary".into(), or_empty(client.get("name")));
        } else if let (true, Some(s)) = (is(record, "direction", "received"), non_empty(settings)) {
            record.insert("beneficiary".into(), or_empty(s.get("company_name")));
        }
    }
    let value = contract.and_then(|k| num_of(k, "value"));
    let required = num_of(record, "required_pct");
    if num_of(record, "amount").is_none() {
        if let (Some(req), Some(v)) = (required, value.filter(|v| *v != 0.0)) {
            record.insert("amount".into(), float(idr(v * req / 100.0)));
        }
    }
    let amount = num_of(record, "amount");
    let share = match (amount, value.filter(|v| *v != 0.0)) {
        (Some(a), Some(v)) => pct(a, v, 2),
        _ => None,
    };
    record.insert("pct_of_contract".into(), opt(share));
    for (target, key) in [
        ("fee_amount", "fee_pct"),
        ("collateral_amount", "collateral_pct"),
    ] {
        let rate = num_of(record, key).filter(|x| *x != 0.0);
        let out = match (amount.filter(|a| *a != 0.0), rate) {
            (Some(a), Some(r)) => float(idr(a * r / 100.0)),
            _ => Value::Null,
        };
        record.insert(target.into(), out);
    }
    let (issue, expiry) = (
        parse_date(record.get("issue_date")),
        parse_date(record.get("expiry_date")),
    );
    if let (Some(i), Some(e)) = (issue, expiry) {
        if e < i {
            return Err(commercial("The expiry date is before the issue date"));
        }
    }
    let status = expiry_status(record, c.guarantee_warning_days, today_);
    record.insert("expiry_status".into(), json!(status));
    let mut checks = Vec::new();
    let end = contract.and_then(|k| parse_date(k.get("end_date")));
    let bond = ["performance", "advance", "maintenance"]
        .iter()
        .any(|t| is(record, "type", t));
    if let (Some(e), Some(end)) = (expiry, end) {
        if e < end && bond {
            checks.push(check(
                "warn",
                "The guarantee expires before the contract work ends.",
                vec![],
            ));
        }
    }
    if let (Some(req), Some(a), Some(v)) = (required, amount, value.filter(|v| *v != 0.0)) {
        if (a - v * req / 100.0).abs() > 1.0 {
            checks.push(check(
                "info",
                "The amount differs from the required {pct}% of the contract value.",
                vec![("pct", float(req))],
            ));
        }
    }
    if status == "expiring" {
        checks.push(check(
            "warn",
            "The guarantee expires within {days} days.",
            vec![("days", json!(c.guarantee_warning_days))],
        ));
    } else if status == "expired" {
        checks.push(check("error", "The guarantee has expired.", vec![]));
    }
    record.insert("checks".into(), Value::Array(checks));
    Ok(())
}

/// `expiry_status`: "expired", "expiring" (within the warning days), "ok", or "" when the
/// guarantee is no longer in force or has no expiry date.
pub fn expiry_status(record: &Rec, warning_days: i64, today_: Option<&str>) -> &'static str {
    if ["released", "claimed", "cancelled"]
        .iter()
        .any(|s| is(record, "status", s))
    {
        return "";
    }
    let Some(expiry) = parse_date(record.get("expiry_date")) else {
        return "";
    };
    let days = (expiry - parse_date_str(today_).unwrap_or_else(today)).num_days();
    if days < 0 {
        "expired"
    } else if days <= warning_days {
        "expiring"
    } else {
        "ok"
    }
}

// --------------------------------------------------------------------------- A.1.10–A.1.12 receivables

const AGING_BUCKETS: [(&str, &str); 5] = [
    ("current", "Not yet due"),
    ("d1_30", "1–30 days overdue"),
    ("d31_60", "31–60 days overdue"),
    ("d61_90", "61–90 days overdue"),
    ("over_90", "More than 90 days overdue"),
];
/// The blueprint's matrix: age since the invoice date.
const AGE_BUCKETS: [(&str, &str); 5] = [
    ("lt30", "Less than 30 days"),
    ("d30_90", "30–90 days"),
    ("d91_180", "91–180 days"),
    ("d181_360", "181–360 days"),
    ("over_360", "More than 360 days"),
];
/// Contract kinds that carry the client's contract value (`("contract", "spk", "", None)`).
fn value_kind(c: &Rec) -> bool {
    match c.get("kind") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => ["contract", "spk", ""].contains(&s.as_str()),
        _ => false,
    }
}
const VALUE_STATUSES: [&str; 3] = ["signed", "amended", "closed"];
/// Project stages with a contract.
const CONTRACTED: [&str; 4] = ["contract", "ongoing", "reporting", "completed"];

fn status_in(record: &Rec, key: &str, set: &[&str]) -> bool {
    record
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| set.contains(&s))
}

fn overdue_bucket(days_past_due: i64) -> &'static str {
    match days_past_due {
        d if d <= 0 => "current",
        d if d <= 30 => "d1_30",
        d if d <= 60 => "d31_60",
        d if d <= 90 => "d61_90",
        _ => "over_90",
    }
}

fn ecl_bucket(days_past_due: i64) -> &'static str {
    match days_past_due {
        d if d <= 90 => overdue_bucket(d),
        d if d <= 180 => "d91_180",
        d if d <= 360 => "d181_360",
        _ => "over_360",
    }
}

fn age_bucket(days: i64) -> &'static str {
    match days {
        d if d < 30 => "lt30",
        d if d <= 90 => "d30_90",
        d if d <= 180 => "d91_180",
        d if d <= 360 => "d181_360",
        _ => "over_360",
    }
}

fn is_issued(inv: &Rec) -> bool {
    is(inv, "status", "sent")
}

fn paid_on(inv: &Rec) -> Option<NaiveDate> {
    rows(inv, "payments")
        .iter()
        .filter_map(|p| parse_date(p.get("date")))
        .max()
}

/// The `id` of a record as a dict key.
fn id_of(record: &Rec) -> String {
    record.get("id").map(py::str_of).unwrap_or_default()
}

/// `{r["id"]: r for r in records}` (the last of equal ids wins).
fn by_id(records_: &[Rec]) -> HashMap<String, &Rec> {
    records_.iter().map(|r| (id_of(r), r)).collect()
}

/// `mapping.get(record.get(key) or "")` for string ids.
fn lookup<'a>(map: &HashMap<String, &'a Rec>, record: &Rec, key: &str) -> Option<&'a Rec> {
    match record.get(key) {
        Some(Value::String(s)) => map.get(s).copied(),
        Some(v) if py::truthy(v) => None,
        _ => map.get("").copied(),
    }
}

fn invoice_row(
    inv: &Rec,
    today_: NaiveDate,
    c: &Cfg,
    project: Option<&Rec>,
    client: Option<&Rec>,
) -> AppResult<Rec> {
    let issued = parse_date(inv.get("date")).unwrap_or(today_);
    let due = match parse_date(inv.get("due_date")) {
        Some(d) => d,
        None => add_days(issued, c.payment_days)?,
    };
    let since = (today_ - issued).num_days();
    let past_due = (today_ - due).num_days();
    let (last_note, notes_count) = match inv.get("collection_notes") {
        Some(Value::Array(notes)) => (notes.last().cloned().unwrap_or(Value::Null), notes.len()),
        Some(Value::String(s)) if !s.is_empty() => (
            s.chars()
                .last()
                .map_or(Value::Null, |ch| json!(ch.to_string())),
            s.chars().count(),
        ),
        _ => (Value::Null, 0),
    };
    let out = json!({
        "id": get_or_null(inv, "id"), "number": get_or_null(inv, "number"), "project_id": get_or_null(inv, "project_id"),
        "project": project.map_or(json!(""), |p| or_empty(p.get("name"))),
        "client_id": project.map_or(json!(""), |p| or_empty(p.get("client_id"))),
        "client": client.map_or(json!(""), |c| or_empty(c.get("name"))),
        "date": get_or_null(inv, "date"), "due_date": iso(due),
        "term": or_empty(inv.get("term")), "total": float(num_of(inv, "total").unwrap_or(0.0)),
        "paid": float(num_of(inv, "paid").unwrap_or(0.0)),
        "outstanding": float(num_of(inv, "outstanding").unwrap_or(0.0)), "days_since_invoice": since,
        "days_past_due": past_due.max(0), "bucket": overdue_bucket(past_due), "age_bucket": age_bucket(since),
        "ecl_bucket": ecl_bucket(past_due), "owner": if since > c.npar_days { "npar" } else { "commercial" },
        "last_note": last_note, "notes_count": notes_count,
    });
    Ok(match out {
        Value::Object(m) => m,
        _ => Rec::new(),
    })
}

fn f(record: &Rec, key: &str) -> f64 {
    record.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn s(record: &Rec, key: &str) -> String {
    record
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn add_to(record: &mut Rec, key: &str, x: f64) {
    let now = f(record, key);
    record.insert(key.into(), float(now + x));
}

fn bump(record: &mut Rec, key: &str) {
    let now = record.get(key).and_then(Value::as_i64).unwrap_or(0);
    record.insert(key.into(), json!(now + 1));
}

/// `receivables`: aging by days past due and since the invoice date, NPAR list and the
/// indicative expected credit loss of the invoices sent.
pub fn receivables(
    invoices: &[Rec],
    projects: &[Rec],
    clients: &[Rec],
    settings: Option<&Rec>,
    today_: Option<&str>,
    client_id: Option<&str>,
) -> AppResult<Rec> {
    let c = cfg(settings);
    let as_of = parse_date_str(today_).unwrap_or_else(today);
    let proj = by_id(projects);
    let cli = by_id(clients);
    let mut issued: Vec<&Rec> = invoices.iter().filter(|i| is_issued(i)).collect();
    if let Some(cid) = client_id.filter(|c| !c.is_empty()) {
        issued.retain(|i| lookup(&proj, i, "project_id").is_some_and(|p| is(p, "client_id", cid)));
    }
    let mut rows_: Vec<Rec> = Vec::new();
    for inv in issued {
        let p = lookup(&proj, inv, "project_id");
        let client = p.and_then(|p| lookup(&cli, p, "client_id"));
        let client = match p {
            Some(_) => client,
            None => cli.get("").copied(),
        };
        rows_.push(invoice_row(inv, as_of, &c, p, client)?);
    }
    // Indicative expected credit loss (PSAK 109 simplified approach): outstanding × rate of its band.
    let rates = ecl_rates(settings);
    let mut ecl_buckets: IndexMap<&str, Rec> = ECL_BUCKETS
        .iter()
        .map(|(k, label)| {
            let slot = json!({"key": k, "label": label, "amount": 0.0, "count": 0,
                              "rate_pct": float(ecl_rate(&rates, k)), "ecl": 0.0});
            (*k, slot.as_object().cloned().unwrap_or_default())
        })
        .collect();
    let mut open: Vec<Rec> = Vec::new();
    for mut r in rows_.iter().filter(|r| f(r, "outstanding") > 0.0).cloned() {
        let bucket = s(&r, "ecl_bucket");
        let rate = ecl_rate(&rates, &bucket);
        let outstanding = f(&r, "outstanding");
        let ecl = idr(outstanding * rate / 100.0);
        r.insert("ecl_rate_pct".into(), float(rate));
        r.insert("ecl".into(), float(ecl));
        if let Some(slot) = ecl_buckets.get_mut(bucket.as_str()) {
            add_to(slot, "amount", outstanding);
            bump(slot, "count");
            add_to(slot, "ecl", ecl);
        }
        open.push(r);
    }
    let mut buckets: IndexMap<&str, Rec> = AGING_BUCKETS
        .iter()
        .map(|(k, label)| {
            let slot = json!({"key": k, "label": label, "amount": 0.0, "count": 0});
            (*k, slot.as_object().cloned().unwrap_or_default())
        })
        .collect();
    let mut ages: IndexMap<&str, Rec> = AGE_BUCKETS
        .iter()
        .map(|(k, label)| {
            let slot = json!({"key": k, "label": label, "amount": 0.0, "count": 0});
            (*k, slot.as_object().cloned().unwrap_or_default())
        })
        .collect();
    let mut per_client: IndexMap<String, Rec> = IndexMap::new();
    for r in &open {
        let outstanding = f(r, "outstanding");
        for (target, key) in [
            (&mut buckets, s(r, "bucket")),
            (&mut ages, s(r, "age_bucket")),
        ] {
            if let Some(slot) = target.get_mut(key.as_str()) {
                add_to(slot, "amount", outstanding);
                bump(slot, "count");
            }
        }
        let client_key = s(r, "client_id");
        let slot = per_client.entry(client_key).or_insert_with(|| {
            let mut m = Rec::new();
            m.insert("client_id".into(), get_or_null(r, "client_id"));
            m.insert("client".into(), get_or_null(r, "client"));
            for k in ["outstanding", "npar", "ecl"] {
                m.insert(k.into(), json!(0.0));
            }
            for (k, _) in AGING_BUCKETS {
                m.insert(k.into(), json!(0.0));
            }
            m
        });
        add_to(slot, "outstanding", outstanding);
        add_to(slot, "ecl", f(r, "ecl"));
        add_to(slot, &s(r, "bucket"), outstanding);
        if is(r, "owner", "npar") {
            add_to(slot, "npar", outstanding);
        }
    }
    open.sort_by_key(|r| std::cmp::Reverse(r.get("days_since_invoice").and_then(Value::as_i64)));
    let npar: Vec<Rec> = open
        .iter()
        .filter(|r| is(r, "owner", "npar"))
        .cloned()
        .collect();
    let outstanding: Vec<f64> = open.iter().map(|r| f(r, "outstanding")).collect();
    let ecls: Vec<f64> = open.iter().map(|r| f(r, "ecl")).collect();
    let (outstanding_sum, ecl_sum) = (py_sum(&outstanding), py_sum(&ecls));
    let overdue: Vec<f64> = open
        .iter()
        .filter(|r| !is(r, "bucket", "current"))
        .map(|r| f(r, "outstanding"))
        .collect();
    let npar_amounts: Vec<f64> = npar.iter().map(|r| f(r, "outstanding")).collect();
    let mut by_client: Vec<Rec> = per_client.into_values().collect();
    by_client.sort_by(|a, b| {
        f(b, "outstanding")
            .partial_cmp(&f(a, "outstanding"))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let out = json!({
        "as_of": iso(as_of), "npar_days": c.npar_days,
        "totals": {
            "invoiced": fsum_value(&rows_.iter().map(|r| f(r, "total")).collect::<Vec<_>>()),
            "paid": fsum_value(&rows_.iter().map(|r| f(r, "paid")).collect::<Vec<_>>()),
            "outstanding": fsum_value(&outstanding),
            "overdue": fsum_value(&overdue),
            "npar": fsum_value(&npar_amounts),
            "open_invoices": open.len(),
            "ecl": fsum_value(&ecls),
        },
        "ecl": {"buckets": ecl_buckets.into_values().collect::<Vec<_>>(), "total": fsum_value(&ecls),
                "coverage_pct": opt(pct(ecl_sum, outstanding_sum, 2)), "source": c.ecl_source},
        "buckets": buckets.into_values().collect::<Vec<_>>(),
        "age_buckets": ages.into_values().collect::<Vec<_>>(),
        "by_client": by_client,
        "invoices": open,
        "npar": npar,
    });
    Ok(match out {
        Value::Object(m) => m,
        _ => Rec::new(),
    })
}

/// `payment_behaviour`: average days to pay (fully paid invoices) and the share paid on time
/// among the invoices that have fallen due (paid, or still open past their due date).
fn payment_behaviour(invoices: &[&Rec], today_: NaiveDate, c: &Cfg) -> AppResult<Rec> {
    let mut days: Vec<i64> = Vec::new();
    let (mut due_count, mut on_time, mut late_open) = (0i64, 0i64, 0i64);
    for inv in invoices {
        let Some(issued) = parse_date(inv.get("date")) else {
            continue;
        };
        let due = match parse_date(inv.get("due_date")) {
            Some(d) => d,
            None => add_days(issued, c.payment_days)?,
        };
        let paid = paid_on(inv);
        match paid {
            Some(p) if is(inv, "payment_status", "paid") => {
                days.push((p - issued).num_days());
                due_count += 1;
                if p <= due {
                    on_time += 1;
                }
            }
            _ => {
                if num_of(inv, "outstanding").unwrap_or(0.0) > 0.0 && today_ > due {
                    due_count += 1;
                    late_open += 1;
                }
            }
        }
    }
    let avg = (!days.is_empty())
        .then(|| py_round(days.iter().sum::<i64>() as f64 / days.len() as f64, 1));
    let rate = if due_count != 0 {
        pct(on_time as f64, due_count as f64, 1)
    } else {
        None
    };
    let out = json!({"avg_days_to_pay": opt(avg), "paid_invoices": days.len(),
                     "on_time_rate_pct": opt(rate), "invoices_due": due_count, "late_open": late_open});
    Ok(out.as_object().cloned().unwrap_or_default())
}

/// `contract_values`: contract value per project, from signed client contracts (not SPMK or
/// subcontracts), else the value written on the project.
pub fn contract_values(projects: &[Rec], contracts: &[Rec]) -> IndexMap<String, f64> {
    let mut out: IndexMap<String, f64> = IndexMap::new();
    for c in contracts {
        if value_kind(c) && status_in(c, "status", &VALUE_STATUSES) {
            let key = text(c, "project_id");
            *out.entry(key).or_insert(0.0) += num_of(c, "value").unwrap_or(0.0);
        }
    }
    for p in projects {
        let id = id_of(p);
        if out.contains_key(&id) {
            continue;
        }
        if let Some(v) = num_of(p, "contract_value").filter(|x| *x != 0.0) {
            if status_in(p, "status", &CONTRACTED) {
                out.insert(id, v);
            }
        }
    }
    out
}

/// `latest_progress`: actual progress to date of the latest weekly plan of each project.
fn latest_progress(plans: &[Rec]) -> HashMap<String, f64> {
    let mut out: HashMap<String, (String, f64)> = HashMap::new();
    for w in plans {
        let Some(actual) = w.get("actual_to_date").filter(|v| !v.is_null()) else {
            continue;
        };
        let key = text(w, "date") + &text(w, "updated_at");
        let pid = w.get("project_id").map(py::str_of).unwrap_or_default();
        let newer = out.get(&pid).is_none_or(|(k, _)| key > *k);
        if newer {
            out.insert(pid, (key, num(Some(actual)).unwrap_or(0.0)));
        }
    }
    out.into_iter().map(|(k, v)| (k, v.1)).collect()
}

fn brief(r: &Rec, fields: &[&str]) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), get_or_null(r, "id"));
    for k in fields {
        m.insert((*k).into(), get_or_null(r, k));
    }
    Value::Object(m)
}

fn count_in(map: &mut IndexMap<String, i64>, key: String) {
    *map.entry(key).or_insert(0) += 1;
}

/// `client_card` (A.1.11): statistics, payment behaviour, aging and pipeline of one client.
#[allow(clippy::too_many_arguments)]
pub fn client_card(
    client: &Rec,
    projects: &[Rec],
    contracts: &[Rec],
    invoices: &[Rec],
    plans: &[Rec],
    pbds: &[Rec],
    quotes: &[Rec],
    decisions: &[Rec],
    clients: &[Rec],
    settings: Option<&Rec>,
    today_: Option<&str>,
) -> AppResult<Value> {
    let c = cfg(settings);
    let as_of = parse_date_str(today_).unwrap_or_else(today);
    let client_id = get_or_null(client, "id");
    let mine: Vec<Rec> = projects
        .iter()
        .filter(|p| p.get("client_id") == Some(&client_id))
        .cloned()
        .collect();
    let ids: Vec<Value> = mine.iter().map(|p| get_or_null(p, "id")).collect();
    let in_ids = |r: &Rec| ids.contains(&get_or_null(r, "project_id"));
    let own_contracts: Vec<Rec> = contracts.iter().filter(|k| in_ids(k)).cloned().collect();
    let values = contract_values(&mine, &own_contracts);
    let invs: Vec<Rec> = invoices
        .iter()
        .filter(|i| in_ids(i) && is_issued(i))
        .cloned()
        .collect();
    let ar = receivables(&invs, &mine, clients, settings, Some(&iso(as_of)), None)?;
    let inv_refs: Vec<&Rec> = invs.iter().collect();
    let behaviour = payment_behaviour(&inv_refs, as_of, &c)?;
    let progress = latest_progress(plans);
    let mut by_status: IndexMap<String, i64> = IndexMap::new();
    let mut services: IndexMap<String, i64> = IndexMap::new();
    let mut provinces: IndexMap<String, i64> = IndexMap::new();
    let mut sorted: Vec<&Rec> = mine.iter().collect();
    sorted.sort_by_key(|p| std::cmp::Reverse(text(p, "start_date")));
    let mut project_rows: Vec<Value> = Vec::new();
    for p in sorted {
        count_in(&mut by_status, text(p, "status"));
        for sv in rows_values(p, "services") {
            count_in(&mut services, py::str_of(&sv));
        }
        if truthy(p, "province") {
            count_in(&mut provinces, text(p, "province"));
        }
        let pid = get_or_null(p, "id");
        let pi: Vec<&Rec> = invs
            .iter()
            .filter(|i| i.get("project_id") == Some(&pid))
            .collect();
        let money = |key: &str| {
            let xs: Vec<Option<f64>> = pi.iter().map(|i| num_of(i, key)).collect();
            match sum_or_zero(&xs) {
                (total, true) => float(total),
                _ => json!(0),
            }
        };
        let services_v = match p.get("services") {
            Some(v) if py::truthy(v) => v.clone(),
            _ => json!([]),
        };
        project_rows.push(json!({
            "id": pid, "code": get_or_null(p, "code"), "name": get_or_null(p, "name"),
            "status": get_or_null(p, "status"), "province": or_empty(p.get("province")),
            "services": services_v, "start_date": get_or_null(p, "start_date"),
            "contract_value": opt(values.get(&id_of(p)).copied()),
            "invoiced": money("total"), "paid": money("paid"), "outstanding": money("outstanding"),
            "progress_pct": opt(progress.get(&id_of(p)).copied()),
        }));
    }
    let years: Vec<i64> = mine
        .iter()
        .filter_map(|p| {
            let year: String = text(p, "start_date").chars().take(4).collect();
            (!year.is_empty() && year.chars().all(|c| c.is_ascii_digit()))
                .then(|| year.parse().ok())
                .flatten()
        })
        .collect();
    let since = num_of(client, "since_year")
        .filter(|x| *x != 0.0)
        .or_else(|| years.iter().min().map(|y| *y as f64));
    let totals = ar
        .get("totals")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let npar_amount = f(&totals, "npar");
    let rate = behaviour.get("on_time_rate_pct").and_then(Value::as_f64);
    let rating = if npar_amount > 0.0 || rate.is_some_and(|r| r < 50.0) {
        "poor"
    } else if rate.is_some_and(|r| r < 80.0) || f(&totals, "overdue") > 0.0 {
        "watch"
    } else if rate.is_none() {
        "new"
    } else {
        "good"
    };
    let mut client_out = Map::new();
    for k in [
        "id",
        "name",
        "type",
        "pricing_tier",
        "contact_person",
        "contact_title",
        "phone",
        "email",
        "npwp",
        "address",
    ] {
        client_out.insert(k.into(), get_or_null(client, k));
    }
    client_out.insert(
        "since_year".into(),
        since.map_or(Value::Null, |x| int_value(x.trunc())),
    );
    let mut stats = Map::new();
    stats.insert("projects".into(), json!(mine.len()));
    stats.insert("projects_by_status".into(), json!(by_status));
    stats.insert(
        "contract_value".into(),
        fsum_value(&values.values().copied().collect::<Vec<_>>()),
    );
    for k in ["invoiced", "paid", "outstanding", "overdue", "npar", "ecl"] {
        stats.insert(k.into(), get_or_null(&totals, k));
    }
    for (k, v) in behaviour {
        stats.insert(k, v);
    }
    stats.insert("rating".into(), json!(rating));
    let in_pipeline = |r: &&Rec| in_ids(r);
    Ok(json!({
        "as_of": iso(as_of),
        "client": client_out,
        "stats": stats,
        "services": services, "provinces": provinces, "projects": project_rows,
        "aging": get_or_null(&ar, "buckets"), "age_buckets": get_or_null(&ar, "age_buckets"),
        "invoices": get_or_null(&ar, "invoices"), "npar": get_or_null(&ar, "npar"),
        "pipeline": {
            "pbd": pbds.iter().filter(in_pipeline)
                .map(|r| brief(r, &["number", "project_id", "date", "bid_price", "wf_status"])).collect::<Vec<_>>(),
            "quotes": quotes.iter().filter(in_pipeline)
                .map(|r| brief(r, &["number", "project_id", "date", "status", "total"])).collect::<Vec<_>>(),
            "client_decisions": decisions.iter().filter(in_pipeline)
                .map(|r| brief(r, &["number", "project_id", "date", "decided_price", "proposed_price", "wf_status"]))
                .collect::<Vec<_>>(),
        },
    }))
}

/// `record.get(key) or []` as a list of values.
fn rows_values(record: &Rec, key: &str) -> Vec<Value> {
    match record.get(key) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

// --------------------------------------------------------------------------- A.1.14 overview

/// The records the overview reads (each list as the viewer may see it).
#[derive(Debug, Default, Clone)]
pub struct OverviewData {
    pub projects: Vec<Rec>,
    pub clients: Vec<Rec>,
    pub contracts: Vec<Rec>,
    pub invoices: Vec<Rec>,
    pub pbd: Vec<Rec>,
    pub client_decisions: Vec<Rec>,
    pub quotes: Vec<Rec>,
    pub work_plans: Vec<Rec>,
    pub guarantees: Vec<Rec>,
}

/// `_by(records, key, value)`: count and value total per state.
fn by_state<'a>(
    records_: impl Iterator<Item = &'a Rec>,
    key: &str,
    value: &str,
) -> IndexMap<String, (i64, f64)> {
    let mut out: IndexMap<String, (i64, f64)> = IndexMap::new();
    for r in records_ {
        let k = match r.get(key) {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => "draft".into(),
        };
        let slot = out.entry(k).or_insert((0, 0.0));
        slot.0 += 1;
        slot.1 += num_of(r, value).unwrap_or(0.0);
    }
    out
}

fn by_state_value(map: IndexMap<String, (i64, f64)>) -> Value {
    let m: Map<String, Value> = map
        .into_iter()
        .map(|(k, (count, value))| (k, json!({"count": count, "value": float(value)})))
        .collect();
    Value::Object(m)
}

/// `overview`: commercial figures for the management dashboard.
pub fn overview(
    data: &OverviewData,
    settings: Option<&Rec>,
    service_labels: &[(String, String)],
    today_: Option<&str>,
) -> AppResult<Value> {
    let c = cfg(settings);
    let as_of = parse_date_str(today_).unwrap_or_else(today);
    let as_of_iso = iso(as_of);
    // `{p["id"]: p for p in data["pbd"]}`: the last of equal ids wins, at the first one's place.
    let mut pbds: IndexMap<String, &Rec> = IndexMap::new();
    for p in &data.pbd {
        pbds.insert(id_of(p), p);
    }
    let proj = by_id(&data.projects);
    let ar = receivables(
        &data.invoices,
        &data.projects,
        &data.clients,
        settings,
        Some(&as_of_iso),
        None,
    )?;
    let values = contract_values(&data.projects, &data.contracts);

    let mut plans: Vec<Value> = Vec::new();
    for w in &data.work_plans {
        let mut fresh = w.clone();
        let pbd = match w.get("pbd_id") {
            Some(Value::String(id)) => pbds.get(id).copied(),
            Some(v) if py::truthy(v) => None,
            _ => pbds.get("").copied(),
        };
        match work_plan_compute(&mut fresh, pbd, settings) {
            Ok(()) => {}
            Err(AppError::Invalid(_)) => continue,
            Err(other) => return Err(other),
        }
        let project_name =
            lookup(&proj, w, "project_id").map_or(json!(""), |p| or_empty(p.get("name")));
        plans.push(json!({
            "id": get_or_null(w, "id"), "number": get_or_null(w, "number"), "project_id": get_or_null(w, "project_id"),
            "project": project_name, "wf_status": get_or_null(w, "wf_status"),
            "pbd_budget": get_or_null(&fresh, "pbd_budget"), "plan_budget": get_or_null(&fresh, "total_plan"),
            "drawdown": get_or_null(&fresh, "total_drawdown"), "realised": get_or_null(&fresh, "total_realised"),
            "report_week": get_or_null(&fresh, "report_week"), "duration_weeks": get_or_null(&fresh, "duration_weeks"),
            "planned_pct": get_or_null(&fresh, "planned_to_date"), "actual_pct": get_or_null(&fresh, "actual_to_date"),
            "deviation_pct": get_or_null(&fresh, "deviation"), "cost_ratio_pct": get_or_null(&fresh, "cost_ratio_pct"),
            "bac": get_or_null(&fresh, "bac"), "cpi": get_or_null(&fresh, "cpi"), "spi": get_or_null(&fresh, "spi"),
            "eac": get_or_null(&fresh, "eac"), "vac": get_or_null(&fresh, "vac"),
        }));
    }

    let group_stats = |key_of: &dyn Fn(&Rec) -> Vec<Value>| -> Vec<Map<String, Value>> {
        let mut clients_of: IndexMap<String, Vec<Value>> = IndexMap::new();
        let mut count: IndexMap<String, i64> = IndexMap::new();
        let mut value: HashMap<String, f64> = HashMap::new();
        for p in &data.projects {
            if is(p, "status", "cancelled") {
                continue;
            }
            let mut keys = key_of(p);
            if keys.is_empty() {
                keys.push(json!(""));
            }
            for key in keys {
                let k = py::str_of(&key);
                let cid = get_or_null(p, "client_id");
                let set = clients_of.entry(k.clone()).or_default();
                if !set.contains(&cid) {
                    set.push(cid);
                }
                *count.entry(k.clone()).or_insert(0) += 1;
                *value.entry(k).or_insert(0.0) += values.get(&id_of(p)).copied().unwrap_or(0.0);
            }
        }
        let mut keys: Vec<&String> = count.keys().collect();
        keys.sort_by(|a, b| {
            value[*b]
                .partial_cmp(&value[*a])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        keys.into_iter()
            .map(|k| {
                let mut m = Map::new();
                m.insert("key".into(), json!(k));
                m.insert("clients".into(), json!(clients_of[k].len()));
                m.insert("projects".into(), json!(count[k]));
                m.insert("contract_value".into(), float(value[k]));
                m
            })
            .collect()
    };
    let mut by_service = group_stats(&|p: &Rec| match p.get("services") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    });
    for row in &mut by_service {
        let key = s(row, "key");
        let label = service_labels
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, l)| l.clone())
            .unwrap_or_else(|| {
                if key.is_empty() {
                    "Not set".into()
                } else {
                    key.clone()
                }
            });
        row.insert("label".into(), json!(label));
    }
    let mut by_province = group_stats(&|p: &Rec| vec![or_empty(p.get("province"))]);
    for row in &mut by_province {
        let key = s(row, "key");
        row.insert(
            "label".into(),
            json!(province_name(&key).unwrap_or("Not set")),
        );
        row.insert("zone".into(), json!(province_zone(&key).unwrap_or("")));
    }

    let mut active_amounts: Vec<f64> = Vec::new();
    let mut expiring: Vec<(Option<i64>, Value)> = Vec::new();
    for g in &data.guarantees {
        if !is(g, "status", "issued") {
            continue;
        }
        let status = expiry_status(g, c.guarantee_warning_days, Some(&as_of_iso));
        active_amounts.push(num_of(g, "amount").unwrap_or(0.0));
        if status == "expiring" || status == "expired" {
            let days = parse_date(g.get("expiry_date")).map(|e| (e - as_of).num_days());
            expiring.push((
                days,
                json!({"id": get_or_null(g, "id"), "number": get_or_null(g, "number"), "type": get_or_null(g, "type"),
                       "direction": get_or_null(g, "direction"), "project_id": get_or_null(g, "project_id"),
                       "expiry_date": get_or_null(g, "expiry_date"), "days": days,
                       "amount": opt(num_of(g, "amount")), "status": status}),
            ));
        }
    }
    expiring.sort_by_key(|(d, _)| d.unwrap_or(0));
    let ratios: Vec<f64> = pbds
        .values()
        .filter(|p| is(p, "wf_status", "approved"))
        .filter_map(|p| num_of(p, "cost_ratio_pct"))
        .collect();
    let signed: Vec<&Rec> = data
        .contracts
        .iter()
        .filter(|k| status_in(k, "status", &VALUE_STATUSES))
        .collect();
    let mut by_kind: IndexMap<String, (i64, f64)> = IndexMap::new();
    for k in &signed {
        let kind = match k.get("kind") {
            Some(v) if py::truthy(v) => py::str_of(v),
            _ => "contract".into(),
        };
        let slot = by_kind.entry(kind).or_insert((0, 0.0));
        slot.0 += 1;
        slot.1 += num_of(k, "value").unwrap_or(0.0);
    }
    let client_values: Vec<f64> = signed
        .iter()
        .filter(|k| value_kind(k))
        .map(|k| num_of(k, "value").unwrap_or(0.0))
        .collect();
    let projects_by_status: Map<String, Value> =
        by_state(data.projects.iter(), "status", "contract_value")
            .into_iter()
            .map(|(k, (count, _))| (k, json!(count)))
            .collect();
    let by_client: Vec<Value> = ar
        .get("by_client")
        .and_then(Value::as_array)
        .map(|a| a.iter().take(10).cloned().collect())
        .unwrap_or_default();
    Ok(json!({
        "as_of": as_of_iso,
        "pipeline": {
            "pbd": by_state_value(by_state(pbds.values().copied(), "wf_status", "bid_price")),
            "client_decisions": by_state_value(by_state(data.client_decisions.iter(), "wf_status", "decided_price")),
            "quotes": by_state_value(by_state(data.quotes.iter(), "status", "total")),
            "projects": projects_by_status,
        },
        "contracts": {"count": client_values.len(), "value": fsum_value(&client_values),
                      "by_kind": by_state_value(by_kind)},
        "receivables": get_or_null(&ar, "totals"), "aging": get_or_null(&ar, "buckets"),
        "age_buckets": get_or_null(&ar, "age_buckets"), "npar": get_or_null(&ar, "npar"),
        "ecl": get_or_null(&ar, "ecl"),
        "evm_warning_index": float(c.evm_warning_index),
        "by_client": by_client,
        "projects_budget": plans,
        "clients_by_service": by_service, "clients_by_province": by_province,
        "guarantees": {"active": active_amounts.len(), "amount": fsum_value(&active_amounts),
                       "expiring": expiring.into_iter().map(|(_, v)| v).collect::<Vec<_>>()},
        "cost_ratio": {
            "average_pct": if ratios.is_empty() { Value::Null }
                           else { float(py_round(py_sum(&ratios) / ratios.len() as f64, 2)) },
            "max_pct": float(c.max_cost_ratio_pct), "approved_pbd": ratios.len(),
        },
    }))
}

// --------------------------------------------------------------------------- hooks (entities_commercial.py)

/// `_get(entity, record_id)`: the record, or `None` when the id is empty or not found.
pub fn get_opt(entity: &str, record_id: Option<&Value>) -> AppResult<Option<Record>> {
    let Some(id) = record_id.filter(|v| py::truthy(v)) else {
        return Ok(None);
    };
    match records::get_record(entity, &py::str_of(id)) {
        Ok(r) => Ok(Some(r)),
        Err(AppError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The price list by id (`{r["id"]: r for r in records.list_records("rates")}`).
pub fn rates_by_id() -> AppResult<HashMap<String, Rec>> {
    Ok(records::list_records("rates")?
        .into_iter()
        .map(|r| (id_of(&r), r))
        .collect())
}

fn settings_record() -> AppResult<Option<Record>> {
    records::get_singleton("settings")
}

/// Compute hook of "pbd".
pub fn compute_pbd(record: &mut Record) -> AppResult<()> {
    let rates = rates_by_id()?;
    let project = get_opt("projects", record.get("project_id"))?;
    let client = get_opt("clients", project.as_ref().and_then(|p| p.get("client_id")))?;
    let settings = settings_record()?;
    pbd_compute(
        record,
        &rates,
        settings.as_ref(),
        project.as_ref(),
        client.as_ref(),
    )
}

/// Compute hook of "client_decisions".
pub fn compute_decision(record: &mut Record) -> AppResult<()> {
    let pbd = get_opt("pbd", record.get("pbd_id"))?;
    if let Some(pbd) = non_empty(pbd.as_ref()) {
        if !truthy(record, "project_id") {
            record.insert("project_id".into(), or_empty(pbd.get("project_id")));
        }
    }
    if !truthy(record, "project_id") {
        return Err(AppError::Invalid("Choose the PBD or the project".into()));
    }
    let project = get_opt("projects", record.get("project_id"))?;
    let settings = settings_record()?;
    client_decision_compute(record, pbd.as_ref(), project.as_ref(), settings.as_ref())
}

/// Compute hook of "work_plans".
pub fn compute_work_plan(record: &mut Record) -> AppResult<()> {
    let pbd = get_opt("pbd", record.get("pbd_id"))?;
    let settings = settings_record()?;
    work_plan_compute(record, pbd.as_ref(), settings.as_ref())
}

/// Compute hook of "guarantees".
pub fn compute_guarantee(record: &mut Record) -> AppResult<()> {
    let contract = get_opt("contracts", record.get("contract_id"))?;
    let project = get_opt("projects", record.get("project_id"))?;
    let client = get_opt("clients", project.as_ref().and_then(|p| p.get("client_id")))?;
    let settings = settings_record()?;
    guarantee_compute(
        record,
        contract.as_ref(),
        client.as_ref(),
        settings.as_ref(),
        None,
    )
}

/// Compute hook of "projects": the region zone follows the province.
pub fn compute_project_zone(record: &mut Record) -> AppResult<()> {
    let province = text(record, "province");
    let zone = province_zone(&province).unwrap_or("");
    record.insert("zone".into(), json!(zone));
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Ports of the direct-call tests of `backend/tests/test_erp_commercial.py`, plus the PBD and
    //! work plan figures of its API tests computed without the store.
    use super::*;

    fn rec(v: Value) -> Rec {
        v.as_object().cloned().unwrap_or_default()
    }

    fn scores() -> Vec<Rec> {
        default_factors()
            .iter()
            .map(|f| {
                let score = if f.key == "zone" { 5 } else { 3 };
                rec(json!({"key": f.key, "factor": f.factor, "score": score}))
            })
            .collect()
    }

    #[test]
    fn difficulty_index_defaults_and_zone() {
        let factors = default_factors();
        assert_eq!(factors.len(), 16);
        // 15 factors × 3 + zone C (index 1) = 46; 46 / 16 = 2.875 → index 3 → 11 %.
        let rows = scores();
        let refs: Vec<&Rec> = rows.iter().collect();
        let out = difficulty(&refs, &factors, "C");
        assert_eq!(
            (out.score, out.index, out.scored),
            (Some(2.88), Some(3), 16)
        );
        assert_eq!(premium_of(None, 3), Some(11.0));
        // Half rounds up: 8 factors at 2 and 8 at 3 → 2.5 → index 3.
        let rows: Vec<Rec> = factors
            .iter()
            .enumerate()
            .map(|(i, f)| rec(json!({"key": f.key, "score": if i < 8 { 2 } else { 3 }})))
            .collect();
        let refs: Vec<&Rec> = rows.iter().collect();
        assert_eq!(difficulty(&refs, &factors, "").index, Some(3));
        // Weights from the company settings: zone weight 3 → (3×5 + 15×1) / 18 = 1.667 → 2.
        let settings = rec(json!({
            "difficulty_factors": factors.iter().map(|f| json!({"key": f.key, "factor": f.factor,
                "weight": if f.key == "zone" { 3 } else { 1 }})).collect::<Vec<_>>(),
            "risk_premium_table": [{"index": 2, "premium_pct": 9}],
        }));
        let rows: Vec<Rec> = factors
            .iter()
            .map(|f| rec(json!({"key": f.key, "score": 1})))
            .collect();
        let refs: Vec<&Rec> = rows.iter().collect();
        let out = difficulty(&refs, &effective_factors(Some(&settings)), "N");
        assert_eq!((out.score, out.index), (Some(1.67), Some(2)));
        assert_eq!(
            premium_table(Some(&settings)),
            vec![(1, 5.0), (2, 9.0), (3, 11.0), (4, 14.0), (5, 17.0)]
        );
        assert_eq!(difficulty(&[], &factors, "").index, None);
    }

    #[test]
    fn zone_table_matches_blueprint() {
        let zones: Vec<(&str, i64)> = ZONES.iter().map(|z| (z.zone, z.index)).collect();
        assert_eq!(
            zones,
            vec![
                ("A", 1),
                ("B", 1),
                ("C", 1),
                ("D", 2),
                ("E", 2),
                ("F", 2),
                ("G", 3),
                ("H", 3),
                ("I", 4),
                ("J", 4),
                ("K", 4),
                ("L", 5),
                ("M", 5),
                ("N", 5)
            ]
        );
        assert_eq!(PROVINCES.len(), 38);
        for (code, _) in PROVINCES {
            assert!(province_zone(code).is_some(), "{code}");
        }
        let zoned: usize = ZONES.iter().map(|z| z.codes.len()).sum();
        assert_eq!(zoned, 38);
        assert_eq!(
            (
                province_zone("JK"),
                province_zone("KR"),
                province_zone("PS")
            ),
            (Some("B"), Some("H"), Some("N"))
        );
    }

    fn base_rates() -> HashMap<String, Rec> {
        let mut rates = HashMap::new();
        rates.insert(
            "rate1".to_string(),
            rec(
                json!({"id": "rate1", "code": "DRL-30", "description": "Drilling 30 m", "unit": "m",
                       "price": 750000.0, "internal_price": 600000.0, "min_price": 500000.0}),
            ),
        );
        rates
    }

    fn pbd_data(extra: Value) -> Rec {
        let mut data = rec(json!({
            "date": "2026-10-01", "project_id": "p", "scope": "partial", "services": ["geotechnical"], "duration_weeks": 6.0,
            "difficulty": scores(), "margin_pct": 30.0, "tax_pct": 11.0, "rounding": "1000", "conversion": "spread",
            "costs": [
                {"section": "work", "rate_id": "rate1", "description": "Drilling 30 m", "unit": "m", "qty": 60.0, "unit_cost": 400000.0},
                {"section": "accommodation", "description": "Crew accommodation", "unit": "person-day", "qty": 5.0, "days": 20.0, "unit_cost": 150000.0},
                {"section": "mobilisation", "description": "Rig mobilisation", "unit": "ls", "qty": 1.0, "unit_cost": 6000000.0},
                {"section": "demobilisation", "description": "Rig demobilisation", "unit": "ls", "qty": 1.0, "unit_cost": 5000000.0},
            ],
        }));
        for (k, v) in rec(extra) {
            data.insert(k, v);
        }
        data
    }

    #[test]
    fn pbd_calculation() {
        let project =
            rec(json!({"id": "p", "client_id": "c", "province": "JT", "location": "Semarang"}));
        let mut pbd = pbd_data(json!({}));
        pbd_compute(&mut pbd, &base_rates(), None, Some(&project), None).unwrap();
        assert_eq!(
            (&pbd["client_id"], &pbd["zone"], &pbd["location"]),
            (&json!("c"), &json!("C"), &json!("Semarang"))
        );
        assert_eq!(
            (&pbd["difficulty_index"], &pbd["risk_premium_pct"]),
            (&json!(3), &json!(11.0))
        );
        assert_eq!(pbd["abp"], json!(50_000_000.0));
        assert_eq!(pbd["risk_amount"], json!(5_500_000.0));
        assert_eq!(pbd["margin_amount"], json!(15_000_000.0));
        assert_eq!(pbd["bid_price"], json!(70_500_000.0));
        assert_eq!(pbd["bid_with_vat"], json!(78_255_000.0));
        assert_eq!(pbd["min_client_price"], json!(56_000_000.0));
        assert_eq!(pbd["price_list_value"], json!(45_000_000.0));
        assert_eq!(pbd["cost_ratio_pct"], json!(70.92));
        assert_eq!(pbd["approval_level"], json!("Approver 1"));
        assert!(pbd["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["level"] == "info"));
        assert!(pbd["result"]["summary"]
            .as_str()
            .unwrap()
            .starts_with("Difficulty index = 3; Risk premium = 11 %"));
        let build = &pbd["result"]["tables"][0]["rows"];
        assert_eq!(
            (&build[5][2], &build[4][2]),
            (&json!(70_500_000), &json!(0))
        );

        let mut pbd2 =
            pbd_data(json!({"risk_pct_override": 5.0, "margin_pct": 10.0, "rounding": "1000000"}));
        pbd_compute(&mut pbd2, &base_rates(), None, Some(&project), None).unwrap();
        assert_eq!(
            (&pbd2["bid_price"], &pbd2["cost_ratio_pct"]),
            (&json!(58_000_000.0), &json!(86.21))
        );
        let texts: Vec<&str> = pbd2["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect();
        assert!(texts
            .iter()
            .any(|t| t.contains("above the company maximum")));
        assert!(texts.iter().any(|t| t.contains("set by the committee")));
        let mut pbd3 = pbd_data(json!({"risk_pct_override": 0.0, "margin_pct": 0.0}));
        pbd_compute(&mut pbd3, &base_rates(), None, Some(&project), None).unwrap();
        assert!(pbd3["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["level"] == "error"));
        // AHSP: 41 % markup is above the 10–15 % of Permen PUPR 8/2023.
        let mut ahsp = pbd_data(json!({"cost_reference": "ahsp"}));
        pbd_compute(&mut ahsp, &base_rates(), None, Some(&project), None).unwrap();
        assert_eq!(ahsp["indirect_pct"], json!(41.0));
        let values = ahsp["result"]["values"].as_array().unwrap();
        let with15 = values
            .iter()
            .find(|v| v["label"] == "ABP + 15% indirect cost (AHSP reference)")
            .unwrap();
        assert_eq!(with15["value"], json!(57_500_000));
    }

    #[test]
    fn conversion_separate_and_minimum_price() {
        let mut rates = HashMap::new();
        rates.insert(
            "r1".to_string(),
            rec(json!({"id": "r1", "description": "Drilling", "unit": "m", "min_price": 600000})),
        );
        let pbd = rec(
            json!({"id": "x", "number": "PBD-1", "project_id": "p", "risk_premium_pct": 11, "margin_pct": 30,
            "tax_pct": 11, "conversion": "separate", "costs": [
                {"section": "work", "rate_id": "r1", "description": "Drilling", "qty": 60, "unit_cost": 400000},
                {"section": "accommodation", "description": "Accommodation", "qty": 5, "days": 20, "unit_cost": 150000}]}),
        );
        let client = rec(json!({"pricing_tier": "internal"}));
        let q = quotation_from_pbd(&pbd, &rates, Some(&client), "2026-10-01").unwrap();
        let items: Vec<(f64, f64)> = q["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["qty"].as_f64().unwrap(),
                    i["unit_price"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(items, vec![(60.0, 600000.0), (100.0, 212000.0)]);
        assert_eq!(
            (&q["price_tier"], &q["mob_demob"], &q["valid_until"]),
            (&json!("internal"), &json!("excluded"), &json!("2026-10-31"))
        );
        let mut bad = pbd.clone();
        bad.insert(
            "costs".into(),
            json!([{"section": "other", "description": "x", "qty": 1}]),
        );
        assert_eq!(
            quotation_from_pbd(&bad, &rates, None, "2026-10-01")
                .unwrap_err()
                .to_string(),
            "Every cost line needs a unit cost before the conversion"
        );
        // Spread: k = 1.41, accommodation (15 M) over the drilling (24 M): loading 1.625.
        let mut spread = pbd.clone();
        spread.insert("conversion".into(), json!("spread"));
        let q = quotation_from_pbd(&spread, &rates, None, "2026-10-01").unwrap();
        assert_eq!(q["items"][0]["unit_price"], json!(917000.0));
        assert_eq!(q["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn contract_values_and_gantt_rounding() {
        let projects = vec![
            rec(json!({"id": "a", "status": "tender", "contract_value": 5e8})),
            rec(json!({"id": "b", "status": "ongoing", "contract_value": 3e8})),
            rec(json!({"id": "c", "status": "completed", "contract_value": 9e8})),
        ];
        let contracts = vec![
            rec(json!({"project_id": "c", "kind": "contract", "status": "signed", "value": 1e9})),
            rec(json!({"project_id": "c", "kind": "spmk", "status": "signed", "value": 1e9})),
        ];
        let values = contract_values(&projects, &contracts);
        let got: Vec<(&str, f64)> = values.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(got, vec![("c", 1e9), ("b", 3e8)]);
        let weeks = weeks_from_gantt(
            &[json!({"activity": "x", "start_week": 1, "end_week": 3, "weight_pct": 100})],
            Some(1_000_000.0),
        )
        .unwrap();
        let shares: Vec<f64> = weeks
            .iter()
            .map(|w| w["planned_pct"].as_f64().unwrap())
            .collect();
        assert_eq!(shares, vec![33.33, 33.33, 33.34]);
        let money: Vec<f64> = weeks
            .iter()
            .map(|w| w["budget_plan"].as_f64().unwrap())
            .collect();
        assert_eq!(money, vec![333_333.0, 333_333.0, 333_334.0]);
        assert_eq!(
            weeks_from_gantt(&[json!({"start_week": "2.5"})], None),
            Err(GanttError::Invalid)
        );
        assert_eq!(
            weeks_from_gantt(&[json!({"start_week": 3, "end_week": 2})], None),
            Err(GanttError::Commercial(
                "An activity ends before it starts; check the start and end weeks".into()
            ))
        );
    }

    #[test]
    fn earned_value_bands_and_edge_cases() {
        // CPI = SPI = 47 / 50 = 0.94: between 0.90 and 0.95 → only "watch" remarks.
        let out = earned_value(100_000_000.0, 50.0, 47.0, 50_000_000.0, 0.9);
        assert_eq!((out.cpi, out.spi), (Some(0.94), Some(0.94)));
        assert_eq!(
            (out.eac, out.vac, out.tcpi),
            (Some(106_382_979.0), Some(-6_382_979.0), Some(1.06))
        );
        let levels: Vec<&Value> = out.checks.iter().map(|c| &c["level"]).collect();
        assert_eq!(levels, vec!["info", "info"]);
        // A company threshold of 0.80 turns the 0.806 CPI into a "watch" remark.
        let out = earned_value(50_000_000.0, 60.0, 50.0, 31_000_000.0, 0.80);
        let cpi: Vec<&Value> = out
            .checks
            .iter()
            .filter(|c| c["vars"]["index"] == "CPI")
            .map(|c| &c["level"])
            .collect();
        assert_eq!(cpi, vec!["info"]);
        // Budget used up with 40 % of the work left: TCPI cannot be met (BAC − AC = 0).
        let out = earned_value(10_000_000.0, 80.0, 60.0, 10_000_000.0, 0.9);
        assert_eq!((out.tcpi, out.eac), (None, Some(16_666_667.0)));
        assert!(out.checks.iter().any(|c| c["level"] == "error"));
        // No cost reported yet: no CPI and no EAC; TCPI = 0.7.
        let out = earned_value(100_000_000.0, 30.0, 30.0, 0.0, 0.9);
        assert_eq!(
            (out.cpi, out.eac, out.spi, out.tcpi),
            (None, None, Some(1.0), Some(0.7))
        );
        assert!(out.checks.is_empty());
    }

    #[test]
    fn work_plan_figures() {
        let pbd = rec(
            json!({"abp": 50_000_000.0, "duration_weeks": 6.0, "bid_price": 70_500_000.0, "wf_status": "draft"}),
        );
        let mut wp = rec(json!({
            "start_date": "2026-10-12",
            "activities": [{"activity": "Drilling", "start_week": 1.0, "end_week": 2.0, "weight_pct": 40.0},
                           {"activity": "Laboratory and report", "start_week": 2.0, "end_week": 4.0, "weight_pct": 60.0}],
            "weeks": [{"week": 1.0, "budget_plan": 10_000_000.0, "drawdown": 10_000_000.0, "realised": 9_000_000.0, "actual_pct": 15.0},
                      {"week": 2.0, "budget_plan": 20_000_000.0, "drawdown": 20_000_000.0, "realised": 22_000_000.0, "actual_pct": 35.0},
                      {"week": 3.0, "budget_plan": 12_000_000.0}, {"week": 4.0, "budget_plan": 8_000_000.0}],
        }));
        work_plan_compute(&mut wp, Some(&pbd), None).unwrap();
        assert_eq!(
            (&wp["duration_weeks"], &wp["report_week"]),
            (&json!(4), &json!(2))
        );
        assert_eq!(
            (
                &wp["planned_to_date"],
                &wp["actual_to_date"],
                &wp["deviation"]
            ),
            (&json!(60.0), &json!(50.0), &json!(-10.0))
        );
        assert_eq!(
            (&wp["bac"], &wp["pv"], &wp["ev"], &wp["ac"]),
            (
                &json!(50_000_000),
                &json!(30_000_000),
                &json!(25_000_000),
                &json!(31_000_000)
            )
        );
        assert_eq!(
            (&wp["cpi"], &wp["spi"], &wp["eac"], &wp["vac"], &wp["tcpi"]),
            (
                &json!(0.806),
                &json!(0.833),
                &json!(62_000_000),
                &json!(-12_000_000),
                &json!(1.316)
            )
        );
        let s_curve = &wp["result"]["charts"][0]["series"];
        assert_eq!(
            s_curve[0]["points"],
            json!([
                [0.0, 0.0],
                [1.0, 20.0],
                [2.0, 60.0],
                [3.0, 80.0],
                [4.0, 100.0]
            ])
        );
        assert_eq!(wp["result"]["tables"][0]["rows"][0][1], json!("2026-10-12"));
        let mut dup = rec(json!({"weeks": [{"week": 1.0}, {"week": 1.0}]}));
        assert_eq!(
            work_plan_compute(&mut dup, None, None)
                .unwrap_err()
                .to_string(),
            "Each week may appear only once in the weekly rows"
        );
    }

    #[test]
    fn guarantee_expiry() {
        let st = |status: &str, expiry: &str| {
            expiry_status(
                &rec(json!({"status": status, "expiry_date": expiry})),
                30,
                Some("2026-10-26"),
            )
        };
        assert_eq!(st("issued", "2026-11-10"), "expiring");
        assert_eq!(st("issued", "2026-10-25"), "expired");
        assert_eq!(st("issued", "2027-01-10"), "ok");
        assert_eq!(st("released", "2026-10-25"), "");
        let contract = rec(json!({"value": 111_000_000.0, "end_date": "2027-03-31"}));
        let client = rec(json!({"name": "Klien Uji"}));
        let mut g = rec(
            json!({"type": "performance", "required_pct": 5.0, "fee_pct": 1.0, "collateral_pct": 10.0,
                                "status": "requested", "issue_date": "2026-10-05", "expiry_date": "2027-02-28"}),
        );
        guarantee_compute(
            &mut g,
            Some(&contract),
            Some(&client),
            None,
            Some("2026-10-26"),
        )
        .unwrap();
        assert_eq!(
            (
                &g["amount"],
                &g["pct_of_contract"],
                &g["fee_amount"],
                &g["collateral_amount"]
            ),
            (
                &json!(5_550_000.0),
                &json!(5.0),
                &json!(55_500.0),
                &json!(555_000.0)
            )
        );
        assert_eq!(
            (&g["direction"], &g["beneficiary"]),
            (&json!("issued"), &json!("Klien Uji"))
        );
    }

    #[test]
    fn approval_levels() {
        let settings = rec(json!({"approval_limits": [{"up_to": 1_000_000, "level": "Manager"}]}));
        assert_eq!(approval_level(Some(500_000.0), Some(&settings)), "Manager");
        assert_eq!(approval_level(Some(3e9), None), "Approvers 1 and 2");
        assert_eq!(approval_level(Some(2e10), None), "Approvers 1 to 4");
        assert_eq!(approval_level(Some(0.0), None), "");
    }

    #[test]
    fn expected_credit_loss_provision_matrix() {
        let projects = vec![rec(json!({"id": "p", "client_id": "c", "name": "P"}))];
        let clients = vec![rec(json!({"id": "c", "name": "C"}))];
        let inv = |i: &str, issued: &str, due: &str, amount: f64| {
            rec(
                json!({"id": i, "number": i, "project_id": "p", "status": "sent", "date": issued, "due_date": due,
                       "total": amount, "paid": 0, "outstanding": amount}),
            )
        };
        let invoices = vec![
            inv("a", "2026-10-01", "2026-10-31", 10_000_000.0),
            inv("b", "2026-08-01", "2026-09-15", 10_000_000.0),
            inv("c", "2026-03-01", "2026-04-01", 10_000_000.0),
            inv("d", "2025-01-01", "2025-02-01", 4_000_000.0),
        ];
        let ar = receivables(
            &invoices,
            &projects,
            &clients,
            None,
            Some("2026-10-26"),
            None,
        )
        .unwrap();
        let by: HashMap<String, (f64, f64, f64)> = ar["ecl"]["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["key"].as_str().unwrap().to_string(),
                    (
                        b["amount"].as_f64().unwrap(),
                        b["rate_pct"].as_f64().unwrap(),
                        b["ecl"].as_f64().unwrap(),
                    ),
                )
            })
            .collect();
        assert_eq!(by["current"], (10_000_000.0, 1.0, 100_000.0));
        assert_eq!(by["d31_60"], (10_000_000.0, 5.0, 500_000.0));
        assert_eq!(by["d181_360"], (10_000_000.0, 50.0, 5_000_000.0));
        assert_eq!(by["over_360"], (4_000_000.0, 100.0, 4_000_000.0));
        assert_eq!(ar["ecl"]["total"], json!(9_600_000.0));
        assert_eq!(ar["totals"]["ecl"], json!(9_600_000.0));
        assert_eq!(ar["ecl"]["coverage_pct"], json!(28.24));
        assert_eq!(ar["ecl"]["source"], json!("default"));
        assert_eq!(ar["by_client"][0]["ecl"], json!(9_600_000.0));
        let settings = rec(json!({"ecl_rates": [{"bucket": "d181_360", "rate_pct": 40}]}));
        let ar = receivables(
            &invoices,
            &projects,
            &clients,
            Some(&settings),
            Some("2026-10-26"),
            None,
        )
        .unwrap();
        assert_eq!(
            (&ar["ecl"]["total"], &ar["ecl"]["source"]),
            (&json!(8_600_000.0), &json!("settings"))
        );
        let ecl: HashMap<String, f64> = ar["invoices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["id"].as_str().unwrap().to_string(),
                    r["ecl"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(ecl["a"], 100_000.0);
        assert_eq!(ecl["b"], 500_000.0);
        assert_eq!(ecl["c"], 4_000_000.0);
        assert_eq!(ecl["d"], 4_000_000.0);
        let empty = receivables(&[], &[], &[], None, Some("2026-10-26"), None).unwrap();
        assert_eq!(empty["totals"]["outstanding"], json!(0));
        assert_eq!(empty["ecl"]["coverage_pct"], Value::Null);
    }

    #[test]
    fn helpers_match_python() {
        assert_eq!(num(Some(&json!("1,5"))), None);
        assert_eq!(num(Some(&json!(" 2 "))), Some(2.0));
        assert_eq!(num(Some(&json!(true))), None);
        assert_eq!(num(Some(&json!("inf"))), None);
        assert_eq!(idr(2.5), 3.0);
        assert_eq!(idr(-2.5), -2.0);
        assert_eq!(py_int(&json!(" 1_0 ")), Some(10));
        assert_eq!(py_int(&json!("2.5")), None);
        assert_eq!(py_int(&json!(2.9)), Some(2));
        assert_eq!(slug("Água fría!"), "gua_fr_a");
        assert_eq!(slug("***"), "factor");
        assert_eq!(iso_date("2026-W40-3"), NaiveDate::from_ymd_opt(2026, 9, 30));
        assert_eq!(iso_date("20261001"), NaiveDate::from_ymd_opt(2026, 10, 1));
        assert_eq!(iso_date("2026-02-30"), None);
        assert_eq!(
            parse_date(Some(&json!("2026-10-01T10:00"))),
            NaiveDate::from_ymd_opt(2026, 10, 1)
        );
        assert_eq!(py_index(3, -1), Some(2));
        assert_eq!(py_index(3, -4), None);
    }
}
