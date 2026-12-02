//! Dashboard figures, weekly and monthly summaries, their AI narrative and the data snapshot the
//! AI assistant answers from (port of `analytics.py`).
//!
//! Borehole logs come in as the CSV rows (`storage.load_reports()`): every value a string, but
//! values of other JSON types are read the way Python reads them.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::calcbase::{fmt_g, parse_py_float, py_round, py_sum};
use crate::ollama_client::{self, AiUnavailable};
use crate::pyjson::{self, Style};
use crate::records::Record;
use crate::{config, py};

// --------------------------------------------------------------------------- parsing

/// `parse_float`: a finite number, or `None` for empty, "None", unparsable or non-finite values.
pub fn parse_float(val: Option<&Value>) -> Option<f64> {
    let number = match val? {
        Value::Null => return None,
        Value::String(s) if s.is_empty() || s == "None" => return None,
        Value::String(s) => parse_py_float(s)?,
        Value::Number(n) => n.as_f64()?,
        Value::Bool(b) => f64::from(u8::from(*b)),
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// The date formats `datetime.strptime` is used with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateFormat {
    /// `%Y-%m-%d`
    YmdDash,
    /// `%d/%m/%Y`
    DmySlash,
    /// `%Y/%m/%d`
    YmdSlash,
}

fn month_ok(p: &[u8]) -> bool {
    match p {
        [a] => (b'1'..=b'9').contains(a),
        [b'1', b] => (b'0'..=b'2').contains(b),
        [b'0', b] => (b'1'..=b'9').contains(b),
        _ => false,
    }
}

fn day_ok(p: &[u8]) -> bool {
    match p {
        [a] => (b'1'..=b'9').contains(a),
        [b'3', b] => *b == b'0' || *b == b'1',
        [b'1' | b'2', b] => b.is_ascii_digit(),
        [b'0' | b' ', b] => (b'1'..=b'9').contains(b),
        _ => false,
    }
}

/// `datetime.strptime(text, format).date()`: Python's rules (four-digit year, month and day with
/// or without a leading zero, the whole text consumed, a real calendar date).
pub fn strptime(text: &str, format: DateFormat) -> Option<NaiveDate> {
    let sep = if format == DateFormat::YmdDash {
        '-'
    } else {
        '/'
    };
    let parts: Vec<&str> = text.split(sep).collect();
    let [a, b, c] = parts.as_slice() else {
        return None;
    };
    let (y, m, d) = match format {
        DateFormat::DmySlash => (*c, *b, *a),
        _ => (*a, *b, *c),
    };
    if y.len() != 4 || !y.bytes().all(|x| x.is_ascii_digit()) {
        return None;
    }
    if !month_ok(m.as_bytes()) || !day_ok(d.as_bytes()) {
        return None;
    }
    let year: i32 = y.parse().ok()?;
    let month: u32 = m.parse().ok()?;
    let day: u32 = d.trim_start().parse().ok()?;
    if year < 1 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

/// `parse_date`: `YYYY-MM-DD`, `DD/MM/YYYY` or `YYYY/MM/DD`.
pub fn parse_date(val: Option<&Value>) -> Option<NaiveDate> {
    let val = val?;
    if !py::truthy(val) {
        return None;
    }
    let text = py::str_of(val);
    let s = py::strip(&text);
    [
        DateFormat::YmdDash,
        DateFormat::DmySlash,
        DateFormat::YmdSlash,
    ]
    .into_iter()
    .find_map(|f| strptime(s, f))
}

fn midnight(date: NaiveDate) -> NaiveDateTime {
    date.and_time(NaiveTime::MIN)
}

/// One borehole log as the summaries read it (`normalize_row`).
#[derive(Debug, Clone, Default)]
pub struct Norm {
    pub borehole_id: String,
    pub project: String,
    pub site: String,
    pub start_date: String,
    pub start_dt: Option<NaiveDate>,
    pub end_dt: Option<NaiveDate>,
    pub method: String,
    pub final_depth: Option<f64>,
    pub groundwater_depth: Option<f64>,
    pub groundwater_flag: bool,
    pub soil_description: String,
    pub uscs: String,
    pub avg_spt: Option<f64>,
    pub contractor: String,
    pub geologist: String,
    pub remarks: String,
}

fn text(row: &Record, key: &str) -> String {
    py::str_or_empty(row.get(key))
}

pub fn normalize_row(row: &Record) -> Norm {
    let start_dt = parse_date(row.get("StartDate"));
    let end_dt = parse_date(row.get("EndDate")).or(start_dt);
    let flag = py::str_of(row.get("GroundwaterEncountered").unwrap_or(&Value::Null)).to_lowercase();
    Norm {
        borehole_id: text(row, "BoreholeID"),
        project: text(row, "ProjectName"),
        site: text(row, "SiteName"),
        start_date: text(row, "StartDate"),
        start_dt,
        end_dt,
        method: text(row, "DrillingMethod"),
        final_depth: parse_float(row.get("FinalDepth_m")),
        groundwater_depth: parse_float(row.get("GroundwaterDepth_m")),
        groundwater_flag: matches!(flag.as_str(), "true" | "yes" | "1"),
        soil_description: text(row, "SoilDescription"),
        uscs: text(row, "USCS_Class"),
        avg_spt: parse_float(row.get("Avg_SPT_N60")),
        contractor: text(row, "Contractor"),
        geologist: text(row, "LoggingGeologist"),
        remarks: text(row, "Remarks"),
    }
}

/// The logs with a start date, oldest first (stable for equal dates).
fn dated_rows(rows_raw: &[Record]) -> Vec<Norm> {
    let mut rows: Vec<Norm> = rows_raw
        .iter()
        .map(normalize_row)
        .filter(|r| r.start_dt.is_some())
        .collect();
    rows.sort_by_key(|r| r.start_dt);
    rows
}

/// `filter_period`: weekly = the given days (or the last 7 days), monthly = the given month (or
/// the last 30 days).
pub fn filter_period(
    rows: &[Norm],
    period: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    month: Option<i64>,
    year: Option<i64>,
) -> Vec<Norm> {
    let month = month.filter(|m| *m != 0);
    let year = year.filter(|y| *y != 0);
    let now = config::local_now();
    rows.iter()
        .filter(|r| {
            let Some(dt) = r.start_dt else {
                return false;
            };
            if period == "weekly" {
                match (start_date, end_date) {
                    (Some(s), Some(e)) => s <= dt && dt <= e,
                    _ => midnight(dt) >= now - TimeDelta::days(7),
                }
            } else {
                match (month, year) {
                    (Some(m), Some(y)) => {
                        use chrono::Datelike;
                        i64::from(dt.year()) == y && i64::from(dt.month()) == m
                    }
                    _ => midnight(dt) >= now - TimeDelta::days(30),
                }
            }
        })
        .cloned()
        .collect()
}

fn avg(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let vals: Vec<f64> = values.flatten().collect();
    if vals.is_empty() {
        return None;
    }
    Some(py_round(py_sum(&vals) / vals.len() as f64, 2))
}

/// `round(sum((r["final_depth"] or 0) for r in rows), 1)`: an int 0 when no depth adds anything.
fn meterage(rows: &[Norm]) -> Value {
    let vals: Vec<f64> = rows
        .iter()
        .filter_map(|r| r.final_depth)
        .filter(|x| *x != 0.0)
        .collect();
    if vals.is_empty() {
        json!(0)
    } else {
        Value::from(py_round(py_sum(&vals), 1))
    }
}

fn ymd(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn period_range(rows: &[Norm]) -> (Option<String>, Option<String>) {
    let dates: Vec<NaiveDate> = rows.iter().filter_map(|r| r.start_dt).collect();
    match (dates.first(), dates.last()) {
        (Some(a), Some(b)) => (Some(ymd(*a)), Some(ymd(*b))),
        _ => (None, None),
    }
}

fn range_value(range: &(Option<String>, Option<String>)) -> Value {
    json!({"from": range.0, "to": range.1})
}

/// `collections.Counter` of the non-empty texts, in first-seen order.
#[derive(Debug, Default)]
struct Counter(Vec<(String, i64)>);

impl Counter {
    fn of<'a>(items: impl Iterator<Item = &'a str>) -> Self {
        let mut out = Counter::default();
        for item in items.filter(|s| !s.is_empty()) {
            match out.0.iter_mut().find(|(k, _)| k == item) {
                Some((_, n)) => *n += 1,
                None => out.0.push((item.to_string(), 1)),
            }
        }
        out
    }

    /// `most_common(n)`: by count, first-seen first among equal counts.
    fn most_common(&self, n: usize) -> Vec<(String, i64)> {
        let mut items = self.0.clone();
        items.sort_by_key(|item| std::cmp::Reverse(item.1));
        items.truncate(n);
        items
    }

    fn to_value(&self) -> Value {
        Value::Object(self.0.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
    }

    fn top(&self) -> Value {
        self.most_common(1)
            .into_iter()
            .next()
            .map_or(Value::Null, |(k, _)| Value::String(k))
    }
}

fn sorted_set<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = items
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

// --------------------------------------------------------------------------- words

/// Words in the generated summary text, per interface language (en, id).
struct Words {
    to: &'static str,
    up_to: &'static str,
    title: &'static str,
    latest: &'static str,
    weekly: &'static str,
    monthly: &'static str,
    boreholes: &'static str,
    projects: &'static str,
    sites: &'static str,
    meterage: &'static str,
    avg_depth: &'static str,
    avg_gw: &'static str,
    avg_spt: &'static str,
    methods: &'static str,
    uscs: &'static str,
    highlights: &'static str,
    line: &'static str,
    months: [&'static str; 12],
}

const EN: Words = Words {
    to: "to",
    up_to: "Up to",
    title: "Soil boring {period} summary ({label})",
    latest: "latest interval",
    weekly: "weekly",
    monthly: "monthly",
    boreholes: "Boreholes executed",
    projects: "Active projects",
    sites: "Sites logged",
    meterage: "Total meterage drilled",
    avg_depth: "Average final depth",
    avg_gw: "Average groundwater depth",
    avg_spt: "Average SPT N60",
    methods: "Dominant methods",
    uscs: "Dominant USCS classes",
    highlights: "Highlights:",
    line: "{date} | {id} at {project} ({site}): depth {depth}",
    months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
};

const ID: Words = Words {
    to: "s.d.",
    up_to: "Sampai",
    title: "Ringkasan {period} pengeboran tanah ({label})",
    latest: "periode terakhir",
    weekly: "mingguan",
    monthly: "bulanan",
    boreholes: "Titik bor dikerjakan",
    projects: "Proyek aktif",
    sites: "Lokasi tercatat",
    meterage: "Total meter bor",
    avg_depth: "Rata-rata kedalaman akhir",
    avg_gw: "Rata-rata kedalaman muka air tanah",
    avg_spt: "Rata-rata SPT N60",
    methods: "Metode dominan",
    uscs: "Kelas USCS dominan",
    highlights: "Sorotan:",
    line: "{date} | {id} di {project} ({site}): kedalaman {depth}",
    months: [
        "Januari",
        "Februari",
        "Maret",
        "April",
        "Mei",
        "Juni",
        "Juli",
        "Agustus",
        "September",
        "Oktober",
        "November",
        "Desember",
    ],
};

fn words(lang: &str) -> &'static Words {
    if lang == "id" {
        &ID
    } else {
        &EN
    }
}

/// `template.format(**values)` for `{name}` fields (values are never formatted again).
fn format_named(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let name = &after[..close];
                match values.iter().find(|(k, _)| *k == name) {
                    Some((_, v)) => out.push_str(v),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

// --------------------------------------------------------------------------- dashboard

/// `compute_dashboard`: the KPIs of all dated logs.
pub fn compute_dashboard(rows_raw: &[Record], lang: &str) -> Map<String, Value> {
    let rows = dated_rows(rows_raw);
    let avg_depth = avg(rows.iter().map(|r| r.final_depth));
    let avg_gw = avg(rows
        .iter()
        .filter(|r| r.groundwater_flag)
        .map(|r| r.groundwater_depth));
    let methods = Counter::of(rows.iter().map(|r| r.method.as_str()));
    let uscs = Counter::of(rows.iter().map(|r| r.uscs.as_str()));
    let projects = sorted_set(rows.iter().map(|r| r.project.as_str()));
    let contractors = Counter::of(rows.iter().map(|r| r.contractor.as_str()));

    let range = period_range(&rows);
    let period_label = match &range {
        (Some(a), Some(b)) => Some(format!("{a} {} {b}", words(lang).to)),
        _ => None,
    };

    let mut recent: Vec<&Norm> = rows.iter().collect();
    recent.sort_by_key(|r| std::cmp::Reverse(r.start_dt));
    let recent: Vec<Value> = recent
        .into_iter()
        .take(5)
        .map(|r| {
            json!({
                "borehole_id": r.borehole_id,
                "project": r.project,
                "site": r.site,
                "start_date": r.start_date,
                "final_depth_m": r.final_depth,
                "groundwater_depth_m": r.groundwater_depth,
                "method": r.method,
            })
        })
        .collect();

    let out = json!({
        "total_boreholes": rows.len(),
        "avg_final_depth_m": avg_depth,
        "avg_groundwater_depth_m": avg_gw,
        "total_meterage_m": meterage(&rows),
        "active_projects": projects.len(),
        "project_list": projects,
        "method_breakdown": methods.to_value(),
        "uscs_breakdown": uscs.to_value(),
        "top_contractor": contractors.top(),
        "period_range": range_value(&range),
        "period_label": period_label,
        "recent_reports": recent,
    });
    match out {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `build_dashboard_report`: the KPIs and their narrative (or the prompt for the browser's AI).
pub fn build_dashboard_report(rows_raw: &[Record], lang: &str) -> Map<String, Value> {
    let mut report = compute_dashboard(rows_raw, lang);
    let narrative = if report.get("total_boreholes").is_some_and(py::truthy) {
        narrative(
            "Soil boring operations dashboard",
            DASHBOARD_INSTRUCTION,
            &Value::Object(report.clone()),
        )
    } else {
        no_narrative()
    };
    report.extend(narrative);
    report
}

const DASHBOARD_INSTRUCTION: &str =
    "Review the soil boring KPIs and write a short executive briefing (<=90 words). \
Highlight borehole volume, depth progression, groundwater observations, and \
any notable contractors or methods.";

const SUMMARY_INSTRUCTION: &str =
    "You are a geotechnical engineer summarizing soil boring progress. \
Using the provided statistics, craft a concise executive summary (<=120 words) \
covering drilling volume, groundwater conditions, soil behavior, and any risk signals.";

// --------------------------------------------------------------------------- summaries

/// What a summary covers (`build_summary_report` keyword arguments).
#[derive(Debug, Clone, Default)]
pub struct SummaryOptions {
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub month: Option<i64>,
    pub year: Option<i64>,
    pub lang: String,
}

fn opt_text(value: Option<f64>) -> Option<String> {
    value.map(py::float_repr)
}

/// `build_summary_report`: the weekly or monthly summary text, figures and narrative.
pub fn build_summary_report(rows_raw: &[Record], period: &str, o: &SummaryOptions) -> Value {
    let w = words(&o.lang);
    let rows_all = dated_rows(rows_raw);
    let rows = filter_period(&rows_all, period, o.start_date, o.end_date, o.month, o.year);
    let now = format!(
        "{} {}",
        config::local_now().format("%Y-%m-%d %H:%M"),
        config::timezone_label()
    );

    let projects = sorted_set(rows.iter().map(|r| r.project.as_str()));
    let sites = sorted_set(rows.iter().map(|r| r.site.as_str()));
    let methods = Counter::of(rows.iter().map(|r| r.method.as_str()));
    let uscs = Counter::of(rows.iter().map(|r| r.uscs.as_str()));
    let contractors = Counter::of(rows.iter().map(|r| r.contractor.as_str()));

    let avg_depth = avg(rows.iter().map(|r| r.final_depth));
    let avg_gw = avg(rows
        .iter()
        .filter(|r| r.groundwater_flag)
        .map(|r| r.groundwater_depth));
    let avg_spt = avg(rows.iter().map(|r| r.avg_spt));
    let total_meterage = meterage(&rows);

    let weekly_range = match (o.start_date, o.end_date) {
        (Some(s), Some(e)) if period == "weekly" => Some((Some(ymd(s)), Some(ymd(e)))),
        _ => None,
    };
    let actual_range = match weekly_range {
        // Label the range the user asked for, not just the days that happen to have logs.
        Some(r) => r,
        None => match (rows.first(), rows.last()) {
            (Some(a), Some(b)) => (a.start_dt.map(ymd), b.start_dt.map(ymd)),
            _ => (None, None),
        },
    };

    let mut period_label: Option<String> = None;
    if period == "weekly" {
        if let (Some(a), Some(b)) = &actual_range {
            period_label = Some(format!("{a} {} {b}", w.to));
        }
    } else if period == "monthly" {
        match (o.month.filter(|m| *m != 0), o.year.filter(|y| *y != 0)) {
            (Some(m), Some(y)) => {
                let name = usize::try_from(m - 1)
                    .ok()
                    .and_then(|i| w.months.get(i))
                    .copied()
                    .unwrap_or("");
                period_label = Some(format!("{name} {y}"));
            }
            _ => {
                if let Some(to) = &actual_range.1 {
                    period_label = Some(format!("{} {to}", w.up_to));
                }
            }
        }
    }

    let mut stats = Map::new();
    stats.insert("as_of".into(), json!(now));
    stats.insert("boreholes".into(), json!(rows.len()));
    stats.insert("projects".into(), json!(projects));
    stats.insert("sites".into(), json!(sites));
    stats.insert("avg_final_depth_m".into(), json!(avg_depth));
    stats.insert("avg_groundwater_depth_m".into(), json!(avg_gw));
    stats.insert("avg_spt_n60".into(), json!(avg_spt));
    stats.insert("total_meterage_m".into(), total_meterage.clone());
    stats.insert("method_breakdown".into(), methods.to_value());
    stats.insert("uscs_breakdown".into(), uscs.to_value());
    stats.insert("top_contractor".into(), contractors.top());
    stats.insert("period_range".into(), range_value(&actual_range));
    stats.insert("period_label".into(), json!(period_label));

    let item = |label: &str, value: Option<String>, unit: &str| -> String {
        match value {
            Some(v) if !v.is_empty() => format!("- {label}: {v}{unit}"),
            _ => format!("- {label}: -"),
        }
    };
    let joined = |items: &[String]| {
        if items.is_empty() {
            "-".to_string()
        } else {
            items.join(", ")
        }
    };
    let common = |c: &Counter| {
        let text = c
            .most_common(3)
            .iter()
            .map(|(k, v)| format!("{k} ({v})"))
            .collect::<Vec<_>>()
            .join(", ");
        if text.is_empty() {
            "-".to_string()
        } else {
            text
        }
    };
    let period_word = if period == "weekly" {
        w.weekly
    } else {
        w.monthly
    };
    let mut lines = vec![
        format_named(
            w.title,
            &[
                ("period", period_word),
                ("label", period_label.as_deref().unwrap_or(w.latest)),
            ],
        ),
        item(w.boreholes, Some(rows.len().to_string()), ""),
        item(w.projects, Some(joined(&projects)), ""),
        item(w.sites, Some(joined(&sites)), ""),
        item(w.meterage, Some(py::str_of(&total_meterage)), " m"),
        item(w.avg_depth, opt_text(avg_depth), " m"),
        item(w.avg_gw, opt_text(avg_gw), " m"),
        item(w.avg_spt, opt_text(avg_spt), ""),
        item(w.methods, Some(common(&methods)), ""),
        item(w.uscs, Some(common(&uscs)), ""),
        String::new(),
        w.highlights.to_string(),
    ];

    let mut highlights: Vec<String> = Vec::new();
    for r in &rows[rows.len().saturating_sub(3)..] {
        let desc = py::truncate(&r.soil_description, 120);
        let depth = match r.final_depth {
            Some(d) => format!("{} m", py::float_repr(d)),
            None => "-".to_string(),
        };
        let mut line = format_named(
            w.line,
            &[
                ("date", &r.start_date),
                ("id", &r.borehole_id),
                ("project", &r.project),
                ("site", &r.site),
                ("depth", &depth),
            ],
        );
        if !desc.is_empty() {
            line.push_str(&format!(" – {desc}"));
        }
        lines.push(format!("- {line}"));
        highlights.push(line);
    }

    let narrative = if rows.is_empty() {
        no_narrative()
    } else {
        // "as_of" changes every minute; leaving it out lets the narrative cache work.
        let mut without_time = stats.clone();
        without_time.shift_remove("as_of");
        narrative(
            &format!("Soil boring {period} performance"),
            SUMMARY_INSTRUCTION,
            &json!({"period": period, "stats": without_time, "highlights": highlights}),
        )
    };

    let mut out = Map::new();
    out.insert("period".into(), json!(period));
    out.insert("text".into(), json!(lines.join("\n")));
    out.insert("stats".into(), Value::Object(stats));
    out.insert("highlights".into(), json!(highlights));
    out.extend(narrative);
    out.insert("period_range".into(), range_value(&actual_range));
    out.insert("period_label".into(), json!(period_label));
    Value::Object(out)
}

/// `build_summary_report(reports, period, start_date=..., end_date=..., month=..., year=...,
/// lang=...)` in the shape of the core's `SUMMARY_REPORT` service slot (`GET /api/summaries`).
pub fn summary_report(
    rows_raw: &[Record],
    period: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    month: Option<i64>,
    year: Option<i64>,
    lang: &str,
) -> crate::error::AppResult<Value> {
    let options = SummaryOptions {
        start_date,
        end_date,
        month,
        year,
        lang: lang.to_string(),
    };
    Ok(build_summary_report(rows_raw, period, &options))
}

/// `build_summary_text`.
pub fn build_summary_text(rows_raw: &[Record], period: &str) -> String {
    let report = build_summary_report(
        rows_raw,
        period,
        &SummaryOptions {
            lang: "en".into(),
            ..SummaryOptions::default()
        },
    );
    report
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

// --------------------------------------------------------------------------- AI narrative

const AI_CACHE_TTL: Duration = Duration::from_secs(600);
const AI_CACHE_MAX_ENTRIES: usize = 64;

/// Narratives by content hash; failures are never stored.
fn ai_cache() -> &'static Mutex<IndexMap<String, (Instant, String)>> {
    static CACHE: OnceLock<Mutex<IndexMap<String, (Instant, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(IndexMap::new()))
}

/// Forgets every cached narrative.
pub fn clear_ai_cache() {
    ai_cache().lock().clear();
}

/// Keys sorted at every level (`json.dumps(..., sort_keys=True)`).
fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sort_keys(&map[k])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

/// `json.dumps({"title": title, "data": payload}, indent=2, default=str, sort_keys=True)`.
pub fn narrative_context(title: &str, payload: &Value) -> String {
    pyjson::dumps(
        &sort_keys(&json!({"title": title, "data": payload})),
        Style::INDENT2,
    )
}

fn no_narrative() -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("narrative".into(), Value::Null);
    out.insert("narrative_prompt".into(), Value::Null);
    out
}

/// Server-written narrative, or the prompt so the browser's on-device AI can write it.
fn narrative(title: &str, instruction: &str, payload: &Value) -> Map<String, Value> {
    let configured = ollama_client::ai_server_configured();
    let ask = |question: &str, context: &str| {
        ollama_client::ask_strict(question, Some(context), &[], 90, None)
    };
    narrative_with(title, instruction, payload, configured, &ask)
}

type AskFn<'a> = &'a dyn Fn(&str, &str) -> Result<String, AiUnavailable>;

fn narrative_with(
    title: &str,
    instruction: &str,
    payload: &Value,
    configured: bool,
    ask: AskFn<'_>,
) -> Map<String, Value> {
    let mut out = Map::new();
    match ai_exec_summary(title, instruction, payload, configured, ask) {
        Some(text) => {
            out.insert("narrative".into(), Value::String(text));
            out.insert("narrative_prompt".into(), Value::Null);
        }
        None => {
            out.insert("narrative".into(), Value::Null);
            out.insert(
                "narrative_prompt".into(),
                json!({"instruction": instruction, "context": narrative_context(title, payload)}),
            );
        }
    }
    out
}

/// An AI narrative, cached by content so reloads do not re-run the model. Failures are never
/// cached, so the narrative appears as soon as the AI service is back.
fn ai_exec_summary(
    title: &str,
    instruction: &str,
    payload: &Value,
    configured: bool,
    ask: AskFn<'_>,
) -> Option<String> {
    if !py::truthy(payload) || !configured {
        return None;
    }
    let context = narrative_context(title, payload);
    let key = hex(&Sha256::digest(
        format!("{instruction}\n{context}").as_bytes(),
    ));
    {
        let mut cache = ai_cache().lock();
        if let Some((at, text)) = cache.get(&key).cloned() {
            if at.elapsed() < AI_CACHE_TTL {
                cache.shift_remove(&key);
                cache.insert(key.clone(), (at, text.clone()));
                return Some(text);
            }
        }
    }
    let text = match ask(instruction, &context) {
        Ok(text) => text,
        Err(err) => {
            tracing::info!("Executive summary skipped: {err}");
            return None;
        }
    };
    if text.is_empty() {
        return None;
    }
    let mut cache = ai_cache().lock();
    cache.shift_remove(&key);
    cache.insert(key, (Instant::now(), text.clone()));
    while cache.len() > AI_CACHE_MAX_ENTRIES {
        cache.shift_remove_index(0);
    }
    Some(text)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// --------------------------------------------------------------------------- AI data snapshot

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "what", "which", "that", "this", "with", "from", "have", "has", "are",
    "was", "were", "how", "many", "much", "show", "list", "give", "tell", "about", "all", "any",
    "per", "each", "into", "onto", "over", "under", "than", "then", "there", "their", "them",
    "they", "you", "your", "our", "out", "not",
];

const CONTEXT_COLUMNS: [&str; 14] = [
    "BoreholeID",
    "Project",
    "Site",
    "StartDate",
    "Method",
    "FinalDepth_m",
    "USCS",
    "GroundwaterDepth_m",
    "AvgSPT",
    "Contractor",
    "SoilDescription",
    "Remarks",
    "Strata_m",
    "SPT_N_by_depth",
];

/// `re.findall(r"\w+", text)`.
fn word_tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect()
}

/// `format(value, "g")` of a number, `str()` of anything else.
fn g_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::Number(n)) => fmt_g(n.as_f64().unwrap_or(f64::NAN)),
        Some(v) => py::str_of(v),
        None => "None".into(),
    }
}

/// `int(value or 0)` for blow counts.
fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map_or(0, |x| x.trunc() as i64)),
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::String(s)) => py::strip(s).parse().unwrap_or(0),
        _ => 0,
    }
}

/// Compact text of the depth data, e.g. "0-6 CH lempung; 6-20 SM" and "1.5:5; 18:50/80mm".
pub fn depth_summary(depth: Option<&Value>) -> (String, String) {
    let Some(depth) = depth.filter(|d| py::truthy(d)) else {
        return (String::new(), String::new());
    };
    let rows = |key: &str| -> Vec<&Value> {
        depth
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default()
    };
    let strata = rows("layers")
        .into_iter()
        .map(|layer| {
            let text = format!(
                "{}-{} {} {}",
                g_of(layer.get("top")),
                g_of(layer.get("base")),
                py::str_or_empty(layer.get("uscs")),
                py::truncate(&py::str_or_empty(layer.get("description")), 60)
            );
            py::strip(&text).to_string()
        })
        .collect::<Vec<_>>()
        .join("; ");
    let tests = rows("spt")
        .into_iter()
        .map(|test| {
            let n_value = int_of(test.get("inc1")) + int_of(test.get("inc2"));
            let pen = test.get("penetration_mm");
            let refusal = match pen {
                Some(Value::Number(p)) if py::truthy(&Value::Number(p.clone())) => {
                    p.as_f64().is_some_and(|x| x < 300.0)
                }
                _ => false,
            };
            let mut out = format!("{}:{n_value}", g_of(test.get("depth")));
            if refusal {
                if let Some(p) = pen {
                    out.push_str(&format!("/{}mm", py::str_of(p)));
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("; ");
    (py::truncate(&strata, 400), py::truncate(&tests, 300))
}

fn fmt_number(value: Option<f64>) -> String {
    value.map(py::float_repr).unwrap_or_default()
}

/// One CSV row as Python's `csv.writer(lineterminator="\n")` writes it.
fn csv_row(fields: &[String]) -> String {
    let mut out = String::new();
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let quote =
            field.contains([',', '"', '\n', '\r']) || (fields.len() == 1 && field.is_empty());
        if quote {
            out.push('"');
            out.push_str(&field.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(field);
        }
    }
    out.push('\n');
    out
}

/// `build_ai_context`: the most relevant rows as a CSV block (no prose), header first.
///
/// `max_chars` keeps the block small enough for models with a short context window (the
/// on-device AI); the most relevant rows come first, so the least relevant are dropped and a row
/// is never cut in half.
pub fn build_ai_context(
    question: &str,
    rows_raw: &[Record],
    max_rows: usize,
    max_chars: Option<usize>,
    depth_data: Option<&Map<String, Value>>,
) -> String {
    let mut rows: Vec<Norm> = rows_raw
        .iter()
        .map(normalize_row)
        .filter(|r| r.start_dt.is_some())
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.start_dt));
    let lowered = question.to_lowercase();
    let mut tokens: Vec<&str> = word_tokens(&lowered)
        .into_iter()
        .filter(|t| py::len(t) >= 3 && !STOPWORDS.contains(t))
        .collect();
    tokens.sort_unstable();
    tokens.dedup();

    let score = |r: &Norm| -> usize {
        let fields = [
            &r.project,
            &r.site,
            &r.borehole_id,
            &r.soil_description,
            &r.contractor,
            &r.method,
            &r.uscs,
            &r.geologist,
        ]
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
        let words = word_tokens(&fields);
        tokens.iter().filter(|t| words.contains(t)).count()
    };
    let mut ranked: Vec<(usize, Norm)> = rows.into_iter().map(|r| (score(&r), r)).collect();
    ranked.sort_by_key(|(score, r)| std::cmp::Reverse((*score, r.start_dt)));
    ranked.truncate(max_rows);

    let header: Vec<String> = CONTEXT_COLUMNS.iter().map(|c| c.to_string()).collect();
    let mut buffer = csv_row(&header);
    let mut length = py::len(&buffer);
    for (_, r) in ranked {
        let (strata, spt) = depth_summary(depth_data.and_then(|d| d.get(&r.borehole_id)));
        let line = csv_row(&[
            r.borehole_id.clone(),
            r.project.clone(),
            r.site.clone(),
            r.start_date.clone(),
            r.method.clone(),
            fmt_number(r.final_depth),
            r.uscs.clone(),
            fmt_number(r.groundwater_depth),
            fmt_number(r.avg_spt),
            r.contractor.clone(),
            py::truncate(&r.soil_description, 200),
            py::truncate(&r.remarks, 200),
            strata,
            spt,
        ]);
        let added = py::len(&line);
        if max_chars.is_some_and(|m| length + added > m) {
            break;
        }
        buffer.push_str(&line);
        length += added;
    }
    buffer.trim_end_matches('\n').to_string()
}

#[cfg(test)]
pub(crate) mod tests_support {
    use serde_json::{json, Value};

    use crate::records::Record;

    /// `conftest.sample_report(**overrides)`.
    pub fn sample_report(overrides: Value) -> Record {
        let mut data = json!({
            "BoreholeID": "BH-001",
            "ProjectName": "Proyek Jalan Layang",
            "SiteName": "Zona A",
            "Latitude": "-6.176",
            "Longitude": "106.865",
            "StartDate": "2026-03-10",
            "EndDate": "2026-03-11",
            "DrillingMethod": "Wash Boring + SPT",
            "FinalDepth_m": "30.0",
            "TargetDepth_m": "30",
            "GroundwaterEncountered": true,
            "GroundwaterDepth_m": "2.8",
            "USCS_Class": "CL",
            "Avg_SPT_N60": "14",
            "Contractor": "PT GeoBore",
            "Remarks": "Lapisan lempung, lunak",
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut data, overrides) {
            base.extend(extra);
        }
        match data {
            Value::Object(m) => m,
            _ => Record::new(),
        }
    }
}

#[cfg(test)]
#[path = "analytics_tests.rs"]
mod tests;
