//! Shared shape of worksheet calculation results (port of `backend/app/calcbase.py`).
//!
//! Every calculation returns a JSON object the interface renders without knowing the test:
//!
//! ```text
//! {
//!   "summary": "Label = value unit; Label = value unit",
//!   "values": [{"label": str, "value": number|str|null, "unit": str}],
//!   "tables": [{"title": str, "columns": [str], "rows": [[...]], "key"?: [int], "note"?: int}],
//!   "charts": [chart, ...],
//!   "notes": [str],
//!   "method": str,
//!   "lab": {...}          // lab tests only
//! }
//! ```
//!
//! Numbers follow Python's JSON output: a value that is a Python `int` is written as an
//! integer and a Python `float` as a float (`1.0`, not `1`). Build them with [`int`] and
//! [`float`] so the output matches the Python server byte for byte.

use serde_json::{json, Map, Value};

/// Input that cannot be calculated; the message is shown to the user (translated by exact text).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct CalcError(pub String);

impl CalcError {
    pub fn new(message: impl Into<String>) -> Self {
        CalcError(message.into())
    }
}

pub type CalcResult<T> = Result<T, CalcError>;

/// A worksheet calculation, dispatched by its Python qualified name (e.g. "calc_field.coordinates").
pub type CalcFn = fn(&Data) -> CalcResult<Value>;

/// Input data of a calculation: the JSON object posted by the form.
pub type Data = Map<String, Value>;

// --------------------------------------------------------------------------- numbers

/// Python's `float(str(value).replace(",", "."))` for a form value; `None` for empty,
/// unparsable or non-finite input (port of `num`).
pub fn num(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    let out = match value {
        Value::Null => return None,
        Value::Bool(_) => return None, // str(True) == "True" is not a number
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => parse_py_float(&s.replace(',', "."))?,
        _ => return None,
    };
    out.is_finite().then_some(out)
}

/// `num(data.get(key))`.
pub fn num_of(data: &Data, key: &str) -> Option<f64> {
    num(data.get(key))
}

/// Python's `float()` on a string: surrounding whitespace allowed, `_` between digits allowed,
/// "inf"/"nan" accepted (callers reject non-finite values).
pub fn parse_py_float(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let cleaned: String = if t.contains('_') {
        let chars: Vec<char> = t.chars().collect();
        let mut out = String::with_capacity(chars.len());
        for (i, c) in chars.iter().enumerate() {
            if *c == '_' {
                let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
                let next_digit = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
                if !(prev_digit && next_digit) {
                    return None;
                }
            } else {
                out.push(*c);
            }
        }
        out
    } else {
        t.to_string()
    };
    let lower = cleaned.to_ascii_lowercase();
    let body = lower.trim_start_matches(['+', '-']);
    if matches!(body, "inf" | "infinity" | "nan") {
        return lower.parse::<f64>().ok().or(Some(f64::NAN));
    }
    // Rust accepts some spellings Python rejects ("1e" is rejected by both; "1." and ".5" by neither).
    cleaned.parse::<f64>().ok()
}

/// `need`: a required number, or the error "<label> is required".
pub fn need(data: &Data, key: &str, label: &str) -> CalcResult<f64> {
    num_of(data, key).ok_or_else(|| CalcError(format!("{label} is required")))
}

/// Rows of an item table that have all the required columns filled in (port of `rows_of`).
pub fn rows_of<'a>(data: &'a Data, key: &str, required: &[&str]) -> Vec<&'a Map<String, Value>> {
    let Some(Value::Array(items)) = data.get(key) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|row| row.as_object())
        .filter(|row| required.iter().all(|k| num(row.get(*k)).is_some()))
        .collect()
}

/// Python's `round(x, ndigits)` for `ndigits >= 0`: the exact binary value rounded half-even to
/// `ndigits` decimals, then read back (Rust's `{:.N}` formatting rounds the same way).
pub fn py_round(x: f64, ndigits: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    if ndigits < 0 {
        let p = 10f64.powi(-ndigits);
        return py_round(x / p, 0) * p;
    }
    let s = format!("{:.*}", ndigits as usize, x);
    let out: f64 = s.parse().unwrap_or(x);
    if out == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        out
    }
}

/// `rnd`: rounded to `digits` significant digits for display; `None` for missing or non-finite.
pub fn rnd(value: Option<f64>, digits: i32) -> Option<f64> {
    let v = value?;
    if !v.is_finite() {
        return None;
    }
    if v == 0.0 {
        return Some(0.0);
    }
    let magnitude = v.abs().log10().floor() as i32;
    Some(py_round(v, (digits - 1 - magnitude).max(0)))
}

/// `rnd(value, 3)`.
pub fn rnd3(value: f64) -> Option<f64> {
    rnd(Some(value), 3)
}

/// Python's `"%g" % x` (6 significant digits, trailing zeros removed).
pub fn fmt_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let sci = format!("{:.5e}", x); // e.g. "1.23457e6", rounded correctly to 6 significant digits
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..6).contains(&exp) {
        let m = strip_zeros(mantissa);
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{m}e{sign}{:02}", exp.abs())
    } else {
        let decimals = (5 - exp).max(0) as usize;
        strip_zeros(&format!("{:.*}", decimals, x))
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// Python's `fmt`: floats as `%g`, everything else as `str()`.
pub fn fmt(value: &Value) -> String {
    match value {
        Value::Number(n) if n.is_f64() => fmt_g(n.as_f64().unwrap_or(f64::NAN)),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

// --------------------------------------------------------------------------- JSON builders

/// A Python `float` as JSON (non-finite values become the strings Python's server sends).
pub fn float(x: f64) -> Value {
    if x.is_finite() {
        Value::from(x)
    } else {
        Value::String(fmt_g(x))
    }
}

/// An optional float (`None` → null).
pub fn opt(x: Option<f64>) -> Value {
    x.map_or(Value::Null, float)
}

/// A Python `int` as JSON.
pub fn int(x: i64) -> Value {
    Value::from(x)
}

/// A string as JSON.
pub fn s(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

/// One `(label, value, unit)` entry of a result's summary or values.
#[derive(Debug, Clone)]
pub struct Item {
    pub label: String,
    pub value: Value,
    pub unit: String,
}

pub fn item(label: impl Into<String>, value: Value, unit: impl Into<String>) -> Item {
    Item {
        label: label.into(),
        value,
        unit: unit.into(),
    }
}

/// The result object (port of `result`).
#[derive(Debug, Default, Clone)]
pub struct Calc {
    pub summary: Vec<Item>,
    pub values: Vec<Item>,
    pub tables: Vec<Value>,
    pub charts: Vec<Value>,
    pub notes: Vec<String>,
    pub method: String,
    pub lab: Option<Map<String, Value>>,
}

impl Calc {
    pub fn to_value(&self) -> Value {
        let summary = self
            .summary
            .iter()
            .filter(|i| !i.value.is_null())
            .map(|i| {
                let unit = if i.unit.is_empty() {
                    String::new()
                } else {
                    format!(" {}", i.unit)
                };
                format!("{} = {}{}", i.label, fmt(&i.value), unit)
            })
            .collect::<Vec<_>>()
            .join("; ");
        let mut out = Map::new();
        out.insert("summary".into(), Value::String(summary));
        out.insert(
            "values".into(),
            Value::Array(
                self.values
                    .iter()
                    .map(|i| json!({"label": i.label, "value": i.value, "unit": i.unit}))
                    .collect(),
            ),
        );
        out.insert("tables".into(), Value::Array(self.tables.clone()));
        out.insert("charts".into(), Value::Array(self.charts.clone()));
        out.insert(
            "notes".into(),
            Value::Array(self.notes.iter().cloned().map(Value::String).collect()),
        );
        out.insert("method".into(), Value::String(self.method.clone()));
        if let Some(lab) = &self.lab {
            let kept: Map<String, Value> = lab
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            out.insert("lab".into(), Value::Object(kept));
        }
        Value::Object(out)
    }
}

pub fn axis(label: &str, log: bool, reverse: bool) -> Value {
    json!({"label": label, "log": log, "reverse": reverse})
}

/// A chart series; points with a missing or non-finite coordinate are dropped, the rest are
/// rounded to 5 significant digits as floats (port of `series`).
pub fn series(name: &str, points: &[(Option<f64>, Option<f64>)], style: &str, dash: bool) -> Value {
    let pts: Vec<Value> = points
        .iter()
        .filter_map(|(x, y)| match (x, y) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some(Value::Array(vec![
                opt(rnd(Some(*x), 5)),
                opt(rnd(Some(*y), 5)),
            ])),
            _ => None,
        })
        .collect();
    json!({"name": name, "points": pts, "style": style, "dash": dash})
}

/// Series from plain `(x, y)` pairs.
pub fn series_xy(name: &str, points: &[(f64, f64)], style: &str, dash: bool) -> Value {
    let pts: Vec<(Option<f64>, Option<f64>)> =
        points.iter().map(|(x, y)| (Some(*x), Some(*y))).collect();
    series(name, &pts, style, dash)
}

/// A chart; series without points are left out (port of `chart`).
pub fn chart(title: &str, x: Value, y: Value, data: Vec<Value>) -> Value {
    let kept: Vec<Value> = data
        .into_iter()
        .filter(|s| {
            s.get("points")
                .and_then(Value::as_array)
                .is_some_and(|p| !p.is_empty())
        })
        .collect();
    json!({"title": title, "x": x, "y": y, "series": kept})
}

/// A result table (port of `table`): float cells are rounded to 4 significant digits;
/// `key` names the columns shown first on small screens, `note` a column shown under the
/// first cell. Unknown key or note columns are a programming error.
pub fn table(
    title: &str,
    columns: &[&str],
    rows: Vec<Vec<Value>>,
    key: Option<&[&str]>,
    note: Option<&str>,
) -> Value {
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            Value::Array(
                row.into_iter()
                    .map(|v| match &v {
                        Value::Number(n) if n.is_f64() => opt(rnd(n.as_f64(), 4)),
                        _ => v,
                    })
                    .collect(),
            )
        })
        .collect();
    let mut out = Map::new();
    out.insert("title".into(), Value::String(title.into()));
    out.insert(
        "columns".into(),
        Value::Array(columns.iter().map(|c| Value::String((*c).into())).collect()),
    );
    out.insert("rows".into(), Value::Array(rows));
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        let idx: Vec<Value> = key
            .iter()
            .map(|k| {
                let i = columns.iter().position(|c| c == k);
                assert!(i.is_some(), "key column not in the table: {k}");
                Value::from(i.unwrap_or(0))
            })
            .collect();
        out.insert("key".into(), Value::Array(idx));
    }
    if let Some(note) = note.filter(|n| !n.is_empty()) {
        let i = columns.iter().position(|c| *c == note);
        assert!(i.is_some(), "note column not in the table: {note}");
        out.insert("note".into(), Value::from(i.unwrap_or(0)));
    }
    Value::Object(out)
}

/// Least squares `y = a + b x`; returns `(a, b, r²)` (port of `linear_fit`).
pub fn linear_fit(xs: &[f64], ys: &[f64]) -> CalcResult<(f64, f64, f64)> {
    let n = xs.len();
    if n < 2 {
        return Err(CalcError::new("At least two points are needed"));
    }
    let nf = n as f64;
    let mx = py_sum(xs) / nf;
    let my = py_sum(ys) / nf;
    let sxx = py_sum(&xs.iter().map(|x| (x - mx).powi(2)).collect::<Vec<_>>());
    if sxx == 0.0 {
        return Err(CalcError::new(
            "The points must not all have the same value",
        ));
    }
    let sxy = py_sum(
        &xs.iter()
            .zip(ys)
            .map(|(x, y)| (x - mx) * (y - my))
            .collect::<Vec<_>>(),
    );
    let b = sxy / sxx;
    let a = my - b * mx;
    let syy = py_sum(&ys.iter().map(|y| (y - my).powi(2)).collect::<Vec<_>>());
    let r2 = if syy != 0.0 {
        (sxy * sxy) / (sxx * syy)
    } else {
        1.0
    };
    Ok((a, b, r2))
}

/// Python's built-in `sum()` of floats (CPython 3.12+, the version the server runs on).
pub fn py_sum(xs: &[f64]) -> f64 {
    py_fsum_like(xs)
}

/// CPython 3.12+ `sum()` of floats: Neumaier-compensated summation.
pub fn py_fsum_like(xs: &[f64]) -> f64 {
    let mut total = 0.0f64;
    let mut c = 0.0f64;
    for &x in xs {
        let t = total + x;
        if total.abs() >= x.abs() {
            c += (total - t) + x;
        } else {
            c += (x - t) + total;
        }
        total = t;
    }
    if c != 0.0 && c.is_finite() {
        total + c
    } else {
        total
    }
}

/// Linear interpolation on monotonic `xs`; `None` outside the range (port of `interpolate`).
pub fn interpolate(x: f64, xs: &[f64], ys: &[f64]) -> Option<f64> {
    for i in 1..xs.len() {
        let (x0, x1) = (xs[i - 1], xs[i]);
        if (x0 <= x && x <= x1) || (x1 <= x && x <= x0) {
            if x1 == x0 {
                return Some(ys[i]);
            }
            return Some(ys[i - 1] + (ys[i] - ys[i - 1]) * (x - x0) / (x1 - x0));
        }
    }
    None
}

/// Every n-th point so long profiles stay small; the last point is always kept (port of `thin`).
pub fn thin<T: Clone>(points: &[T], limit: usize) -> Vec<T> {
    if points.len() <= limit || limit == 0 {
        return points.to_vec();
    }
    let step = points.len().div_ceil(limit);
    let mut kept: Vec<T> = points.iter().step_by(step).cloned().collect();
    if !(points.len() - 1).is_multiple_of(step) {
        if let Some(last) = points.last() {
            kept.push(last.clone());
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_matches_python() {
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(0.375, 2), 0.38);
        assert_eq!(py_round(2.5, 0), 2.0);
        assert_eq!(py_round(3.5, 0), 4.0);
        assert_eq!(py_round(2.675, 2), 2.67);
        assert_eq!(rnd(Some(123456.0), 3), Some(123456.0));
        assert_eq!(rnd(Some(0.0123456), 3), Some(0.0123));
        assert_eq!(rnd(Some(1.23456), 3), Some(1.23));
        assert_eq!(rnd(Some(0.0), 3), Some(0.0));
        assert_eq!(rnd(Some(f64::NAN), 3), None);
    }

    #[test]
    fn g_format_matches_python() {
        let cases = [
            (1.0, "1"),
            (0.5, "0.5"),
            (123456.0, "123456"),
            (1234567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.00001234, "1.234e-05"),
            (2.75e-3, "0.00275"),
            (-12.5, "-12.5"),
            (100.0, "100"),
            (999999.5, "1e+06"),
        ];
        for (x, want) in cases {
            assert_eq!(fmt_g(x), want, "{x}");
        }
    }

    #[test]
    fn num_parses_like_python() {
        assert_eq!(num(Some(&json!("1,5"))), Some(1.5));
        assert_eq!(num(Some(&json!(" 2 "))), Some(2.0));
        assert_eq!(num(Some(&json!("1_000"))), Some(1000.0));
        assert_eq!(num(Some(&json!("inf"))), None);
        assert_eq!(num(Some(&json!(""))), None);
        assert_eq!(num(Some(&json!(true))), None);
        assert_eq!(num(Some(&json!(3))), Some(3.0));
        assert_eq!(num(None), None);
    }

    #[test]
    fn summary_and_table_shape() {
        let calc = Calc {
            summary: vec![
                item("k", float(2.75e-3), "cm/s"),
                item("n", int(3), ""),
                item("x", Value::Null, ""),
            ],
            ..Default::default()
        };
        assert_eq!(calc.to_value()["summary"], json!("k = 0.00275 cm/s; n = 3"));
        let t = table(
            "T",
            &["A", "B"],
            vec![vec![float(1.234567), int(2)]],
            Some(&["B"]),
            Some("A"),
        );
        assert_eq!(
            t,
            json!({"title": "T", "columns": ["A", "B"], "rows": [[1.235, 2]], "key": [1], "note": 0})
        );
    }

    // Port of tests/test_tools.py::test_wide_tables_name_their_key_columns (the `table` part;
    // Python raises ValueError for a key column that is not in the table).
    #[test]
    #[should_panic(expected = "key column not in the table: B")]
    fn table_key_must_name_a_column() {
        table("T", &["A"], vec![vec![int(1)]], Some(&["B"]), None);
    }

    #[test]
    fn thin_keeps_last() {
        let pts: Vec<i32> = (0..10).collect();
        assert_eq!(thin(&pts, 4), vec![0, 3, 6, 9]);
        let pts: Vec<i32> = (0..11).collect();
        assert_eq!(thin(&pts, 4), vec![0, 3, 6, 9, 10]);
    }
}
