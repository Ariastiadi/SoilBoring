//! Small Python compatibility helpers: `str()` of JSON values, `repr()` of floats, `str.strip()`,
//! `str.split()`, truthiness and the timestamp formats the Python server writes.
//!
//! The stored documents and the API answers were produced by Python, so text that is built from
//! values (error messages, numbers in labels, stored timestamps) must come out the same.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;

/// Python's `str.isspace()` for one character (Unicode White_Space plus the ASCII separators
/// U+001C..U+001F, which Python also treats as whitespace).
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `str.split()` (no argument): runs of whitespace separate words, no empty words.
pub fn split_ws(text: &str) -> Vec<&str> {
    text.split(is_space).filter(|w| !w.is_empty()).collect()
}

/// `" ".join(text.split())`: whitespace collapsed to single spaces.
pub fn collapse_ws(text: &str) -> String {
    split_ws(text).join(" ")
}

/// `len(text)`: the number of code points.
pub fn len(text: &str) -> usize {
    text.chars().count()
}

/// `text[:n]`: the first `n` code points.
pub fn truncate(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// Python's `repr(float)` / `str(float)`: the shortest text that reads back to the same number,
/// in fixed notation for exponents -4..=15 and scientific notation (`1e+16`, `1.5e-05`) otherwise.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    // Rust's `{:e}` prints the shortest round-trip digits, e.g. "1.2345e3" or "-5e-7".
    let sci = format!("{x:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if negative { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let point = exp + 1; // digits before the decimal point
        let out = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if (point as usize) >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            let (a, b) = digits.split_at(point as usize);
            format!("{a}.{b}")
        };
        format!("{sign}{out}")
    } else {
        let (first, rest) = digits.split_at(1);
        let mant = if rest.is_empty() {
            first.to_string()
        } else {
            format!("{first}.{rest}")
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{mant}e{esign}{:02}", exp.abs())
    }
}

/// Python's `str(value)` for a JSON value (`True`, `None`, `1.0`, lists and objects as Python
/// would print them).
pub fn str_of(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => number_str(n),
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(repr_of).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", repr_str(k), repr_of(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

fn number_str(n: &serde_json::Number) -> String {
    if n.is_f64() {
        float_repr(n.as_f64().unwrap_or(f64::NAN))
    } else {
        n.to_string()
    }
}

/// Python's `repr(value)` for a JSON value.
pub fn repr_of(value: &Value) -> String {
    match value {
        Value::String(s) => repr_str(s),
        other => str_of(other),
    }
}

/// Python's `repr(str)` (single quotes unless the text holds a single quote and no double quote).
pub fn repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Truthiness of an optional value (a missing key is `None`).
pub fn truthy_opt(value: Option<&Value>) -> bool {
    value.is_some_and(truthy)
}

/// `value in (None, "")`.
pub fn is_none_or_empty_str(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
        || matches!(value, Some(Value::String(s)) if s.is_empty())
}

/// `value in (None, "", [])` (also true for `False`/`0`? no: `0 == ""` is False in Python).
pub fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// `value in (None, "", [], False)`: Python compares with `==`, so `0` and `0.0` (equal to
/// `False`) count as well.
pub fn is_blank_or_false(value: &Value) -> bool {
    match value {
        Value::Bool(false) => true,
        Value::Number(n) => n.as_f64() == Some(0.0),
        other => is_blank(other),
    }
}

/// `(text or "")`: a JSON value as text the way `str(x or "")` gives it.
pub fn str_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(v) if truthy(v) => str_of(v),
        _ => String::new(),
    }
}

/// `datetime.now(timezone.utc).isoformat()` (microseconds left out when they are zero).
pub fn utc_now_iso() -> String {
    iso_utc(Utc::now())
}

/// `dt.isoformat()` of an aware UTC datetime.
pub fn iso_utc(now: DateTime<Utc>) -> String {
    if now.timestamp_subsec_micros() == 0 {
        now.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        now.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
    }
}

/// `datetime.now(timezone.utc).isoformat(timespec="seconds")` and
/// `datetime.now(timezone.utc).replace(microsecond=0).isoformat()`.
pub fn utc_now_iso_seconds() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// `time.time()`.
pub fn time_now() -> f64 {
    let now = Utc::now();
    now.timestamp() as f64 + f64::from(now.timestamp_subsec_nanos()) / 1e9
}

/// `datetime.date.fromisoformat(text)` succeeds (Python 3.11+ rules: `YYYY-MM-DD`, `YYYYMMDD`,
/// and the ISO week forms `YYYY-Www`, `YYYY-Www-D`, `YYYYWww`, `YYYYWwwD`).
pub fn is_iso_date(text: &str) -> bool {
    let b = text.as_bytes();
    let digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
    let num = |s: &[u8]| s.iter().fold(0u32, |acc, d| acc * 10 + u32::from(d - b'0'));
    let valid_ymd = |y: u32, m: u32, d: u32| {
        y >= 1 && chrono::NaiveDate::from_ymd_opt(y as i32, m, d).is_some()
    };
    let valid_week = |y: u32, w: u32, d: u32| {
        y >= 1
            && (1..=7).contains(&d)
            && chrono::NaiveDate::from_isoywd_opt(y as i32, w, weekday(d)).is_some()
    };
    match b.len() {
        10 if b[4] == b'-'
            && b[7] == b'-'
            && digits(&b[..4])
            && digits(&b[5..7])
            && digits(&b[8..]) =>
        {
            valid_ymd(num(&b[..4]), num(&b[5..7]), num(&b[8..]))
        }
        10 if b[4] == b'-'
            && b[5] == b'W'
            && b[8] == b'-'
            && digits(&b[..4])
            && digits(&b[6..8])
            && digits(&b[9..]) =>
        {
            valid_week(num(&b[..4]), num(&b[6..8]), num(&b[9..]))
        }
        8 if digits(b) => valid_ymd(num(&b[..4]), num(&b[4..6]), num(&b[6..])),
        8 if b[4] == b'-' && b[5] == b'W' && digits(&b[..4]) && digits(&b[6..]) => {
            valid_week(num(&b[..4]), num(&b[6..]), 1)
        }
        7 if b[4] == b'W' && digits(&b[..4]) && digits(&b[5..]) => {
            valid_week(num(&b[..4]), num(&b[5..]), 1)
        }
        8 if b[4] == b'W' && digits(&b[..4]) && digits(&b[5..]) => {
            valid_week(num(&b[..4]), num(&b[5..7]), num(&b[7..]))
        }
        _ => false,
    }
}

fn weekday(d: u32) -> chrono::Weekday {
    use chrono::Weekday::*;
    [Mon, Tue, Wed, Thu, Fri, Sat, Sun][(d.clamp(1, 7) - 1) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn float_repr_matches_python() {
        let cases = [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-1.5e-7, "-1.5e-07"),
            (123.456, "123.456"),
            (1764650000.123456, "1764650000.123456"),
            (2.5e300, "2.5e+300"),
            (-0.0, "-0.0"),
            (55.0, "55.0"),
        ];
        for (x, want) in cases {
            assert_eq!(float_repr(x), want, "{x}");
        }
    }

    #[test]
    fn str_and_truthiness() {
        assert_eq!(str_of(&json!(true)), "True");
        assert_eq!(str_of(&json!(null)), "None");
        assert_eq!(str_of(&json!(3)), "3");
        assert_eq!(str_of(&json!(3.0)), "3.0");
        assert_eq!(str_of(&json!(["a", 1])), "['a', 1]");
        assert!(!truthy(&json!(0.0)) && truthy(&json!("x")) && !truthy(&json!({})));
        assert!(is_blank_or_false(&json!(0)) && !is_blank(&json!(0)));
    }

    #[test]
    fn strip_and_split() {
        assert_eq!(strip("\u{1f} a b \n"), "a b");
        assert_eq!(collapse_ws("  Budi   Santoso "), "Budi Santoso");
        assert_eq!(truncate("äöü", 2), "äö");
    }

    #[test]
    fn iso_dates() {
        for ok in [
            "2026-10-01",
            "20261001",
            "2026-W40",
            "2026-W40-3",
            "2026W40",
            "2026W403",
        ] {
            assert!(is_iso_date(ok), "{ok}");
        }
        for bad in [
            "2026-13-01",
            "2026-02-30",
            "26-10-01",
            "2026/10/01",
            "",
            "0000-01-01",
            "2026-W54",
        ] {
            assert!(!is_iso_date(bad), "{bad}");
        }
    }
}
