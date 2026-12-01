//! Python semantics the calculation ports need beyond `calcbase`: truthiness, `str()`,
//! `float()`, `repr()` of strings and floats, f-string fixed decimals, and the arithmetic
//! that raises in Python where Rust would return inf or NaN. Each raising helper returns the
//! exact text of the Python exception, which `sheets.calculate` shows to the user.

use std::cmp::Ordering;

use serde_json::{Map, Value};

use crate::calcbase::{parse_py_float, py_round, CalcError, CalcResult};

/// Python's `ZeroDivisionError` text for `float / 0.0`.
pub const FLOAT_DIV_ZERO: &str = "float division by zero";
/// Python's `ValueError` text of the `math` functions outside their domain.
pub const MATH_DOMAIN: &str = "math domain error";
/// Python's `OverflowError` text when `x ** y` overflows.
pub const POW_OVERFLOW: &str = "(34, 'Numerical result out of range')";

// --------------------------------------------------------------------------- values

/// Python's `bool(value)` of a JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python's `str(value)` of a JSON value (lists and dicts as Python prints them).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// Python's `repr(value)` of a JSON value.
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => repr_str(s),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", repr_str(k), py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Python's `repr(float)`: the shortest digits that round-trip, in fixed notation from 1e-4 up
/// to 1e16 and in exponent notation outside that range.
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
    let sci = format!("{:e}", x.abs()); // shortest round-trip digits, e.g. "1.2345e-5"
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if x < 0.0 { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let mut m = digits[..1].to_string();
        if digits.len() > 1 {
            m.push('.');
            m.push_str(&digits[1..]);
        }
        let esign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{m}e{esign}{:02}", exp.abs());
    }
    let point = exp + 1; // digits before the decimal point
    let body = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if (point as usize) >= digits.len() {
        format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
    } else {
        let (a, b) = digits.split_at(point as usize);
        format!("{a}.{b}")
    };
    format!("{sign}{body}")
}

/// Python's `repr(str)`.
pub fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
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
            c if !is_printable(c) => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// An approximation of Python's `str.isprintable` for one character (control, format,
/// separator and unassigned characters other than the plain space are not printable).
fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    let code = c as u32;
    !(c.is_control()
        || c.is_whitespace()
        || (0x80..0xa0).contains(&code)
        || code == 0xad
        || (0x200b..=0x200f).contains(&code)
        || (0x2028..=0x202e).contains(&code)
        || (0x2060..=0x206f).contains(&code)
        || code == 0xfeff
        || (0xfff9..=0xfffb).contains(&code)
        || (0xd800..=0xdfff).contains(&code)
        || (0xe000..=0xf8ff).contains(&code))
}

/// Python's `str.isspace` for one character.
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `str.strip()` with no arguments.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// The worksheet helper `_txt`: `str(value or "").strip()`.
pub fn txt(value: Option<&Value>) -> String {
    if !truthy(value) {
        return String::new();
    }
    match value {
        Some(v) => strip(&py_str(v)).to_string(),
        None => String::new(),
    }
}

/// `x or default` for an optional float: the default also replaces zero (and -0.0).
pub fn or(x: Option<f64>, default: f64) -> f64 {
    match x {
        Some(v) if v != 0.0 => v,
        _ => default,
    }
}

/// `value == "text"` in Python: true only for a string with exactly that text.
pub fn eq_str(value: Option<&Value>, text: &str) -> bool {
    matches!(value, Some(Value::String(s)) if s == text)
}

/// Python's `float(value)` for a JSON value, with Python's error texts.
pub fn to_float(value: &Value) -> CalcResult<f64> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => parse_py_float(s).ok_or_else(|| {
            CalcError(format!(
                "could not convert string to float: {}",
                repr_str(s)
            ))
        }),
        Value::Null => Err(CalcError::new(
            "float() argument must be a string or a real number, not 'NoneType'",
        )),
        Value::Array(_) => Err(CalcError::new(
            "float() argument must be a string or a real number, not 'list'",
        )),
        Value::Object(_) => Err(CalcError::new(
            "float() argument must be a string or a real number, not 'dict'",
        )),
    }
}

/// `float(row[key])` where the key may be missing (Python's `KeyError` text then).
pub fn float_at(row: &Map<String, Value>, key: &str) -> CalcResult<f64> {
    match row.get(key) {
        Some(v) => to_float(v),
        None => Err(CalcError(repr_str(key))),
    }
}

/// Python's type name of a JSON value, for the error texts of bad input.
pub fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

fn not_iterable(value: &Value) -> CalcError {
    CalcError(format!("'{}' object is not iterable", type_name(value)))
}

/// `[r for r in value or [] if isinstance(r, dict)]`: the rows of an item table. A string or
/// a dict iterates as text and gives no rows; a number cannot be iterated.
pub fn dict_rows(value: Option<&Value>) -> CalcResult<Vec<&Map<String, Value>>> {
    if !truthy(value) {
        return Ok(Vec::new());
    }
    match value {
        Some(Value::Array(items)) => Ok(items.iter().filter_map(Value::as_object).collect()),
        Some(Value::String(_)) | Some(Value::Object(_)) | None => Ok(Vec::new()),
        Some(other) => Err(not_iterable(other)),
    }
}

/// `for r in value or []: r.get(...)`: every element must be a dict (Python's
/// `AttributeError` text otherwise).
pub fn get_rows(value: Option<&Value>) -> CalcResult<Vec<&Map<String, Value>>> {
    if !truthy(value) {
        return Ok(Vec::new());
    }
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|r| {
                r.as_object().ok_or_else(|| {
                    CalcError(format!("'{}' object has no attribute 'get'", type_name(r)))
                })
            })
            .collect(),
        Some(Value::String(_)) | Some(Value::Object(_)) => {
            Err(CalcError::new("'str' object has no attribute 'get'"))
        }
        Some(other) => Err(not_iterable(other)),
        None => Ok(Vec::new()),
    }
}

// --------------------------------------------------------------------------- arithmetic

/// `a / b` on floats: Python raises "float division by zero" for any zero divisor.
pub fn div(a: f64, b: f64) -> CalcResult<f64> {
    if b == 0.0 {
        Err(CalcError::new(FLOAT_DIV_ZERO))
    } else {
        Ok(a / b)
    }
}

/// `math.sqrt`.
pub fn sqrt(x: f64) -> CalcResult<f64> {
    if x < 0.0 {
        Err(CalcError::new(MATH_DOMAIN))
    } else {
        Ok(x.sqrt())
    }
}

/// `math.log`.
pub fn ln(x: f64) -> CalcResult<f64> {
    if x <= 0.0 {
        Err(CalcError::new(MATH_DOMAIN))
    } else {
        Ok(x.ln())
    }
}

/// `math.log10`.
pub fn log10(x: f64) -> CalcResult<f64> {
    if x <= 0.0 {
        Err(CalcError::new(MATH_DOMAIN))
    } else {
        Ok(x.log10())
    }
}

/// `math.fmod`.
pub fn fmod(x: f64, y: f64) -> CalcResult<f64> {
    if x.is_infinite() || y == 0.0 {
        if x.is_nan() || y.is_nan() {
            return Ok(f64::NAN);
        }
        return Err(CalcError::new(MATH_DOMAIN));
    }
    Ok(x % y)
}

/// `math.sin` / `math.cos` / `math.tan` raise on infinite arguments.
pub fn sin(x: f64) -> CalcResult<f64> {
    if x.is_infinite() {
        Err(CalcError::new(MATH_DOMAIN))
    } else {
        Ok(x.sin())
    }
}

pub fn cos(x: f64) -> CalcResult<f64> {
    if x.is_infinite() {
        Err(CalcError::new(MATH_DOMAIN))
    } else {
        Ok(x.cos())
    }
}

pub fn tan(x: f64) -> CalcResult<f64> {
    if x.is_infinite() {
        Err(CalcError::new(MATH_DOMAIN))
    } else {
        Ok(x.tan())
    }
}

/// `x ** y` on floats with Python's errors: zero to a negative power and overflow.
pub fn pow(x: f64, y: f64) -> CalcResult<f64> {
    if y == 0.0 {
        return Ok(1.0);
    }
    if x == 0.0 && y < 0.0 && y.is_finite() {
        return Err(CalcError::new("0.0 cannot be raised to a negative power"));
    }
    if x < 0.0 && x.is_finite() && y.is_finite() && y.fract() != 0.0 {
        // Python returns a complex number here; nothing in the calculations can use it.
        return Err(CalcError::new(MATH_DOMAIN));
    }
    let out = x.powf(y);
    if out.is_infinite() && x.is_finite() && y.is_finite() {
        return Err(CalcError::new(POW_OVERFLOW));
    }
    Ok(out)
}

/// Python's floor division `x // y` on floats.
pub fn floordiv(x: f64, y: f64) -> CalcResult<f64> {
    if y == 0.0 {
        return Err(CalcError::new("float floor division by zero"));
    }
    let m = x % y;
    let mut d = (x - m) / y;
    if m != 0.0 && ((y < 0.0) != (m < 0.0)) {
        d -= 1.0;
    }
    if d != 0.0 {
        let mut f = d.floor();
        if d - f > 0.5 {
            f += 1.0;
        }
        Ok(f)
    } else {
        Ok(0.0f64.copysign(x / y))
    }
}

/// Python's `int(x)` for a float.
pub fn int_of(x: f64) -> CalcResult<i64> {
    if x.is_nan() {
        return Err(CalcError::new("cannot convert float NaN to integer"));
    }
    if x.is_infinite() {
        return Err(CalcError::new("cannot convert float infinity to integer"));
    }
    Ok(x.trunc() as i64)
}

/// Python's `round(x)` with no digits: half to even, as an int.
pub fn round_int(x: f64) -> CalcResult<i64> {
    if x.is_nan() {
        return Err(CalcError::new("cannot convert float NaN to integer"));
    }
    if x.is_infinite() {
        return Err(CalcError::new("cannot convert float infinity to integer"));
    }
    Ok(py_round(x, 0) as i64)
}

/// Python's `max(a, b)`: `b` only when it is strictly greater.
pub fn max2(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Python's `min(a, b)`: `b` only when it is strictly smaller.
pub fn min2(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// Python's `max(list)` (first of the largest); `None` for an empty list.
pub fn max_of(xs: &[f64]) -> Option<f64> {
    let (first, rest) = xs.split_first()?;
    Some(rest.iter().fold(*first, |acc, &x| max2(acc, x)))
}

/// Python's `min(list)` (first of the smallest); `None` for an empty list.
pub fn min_of(xs: &[f64]) -> Option<f64> {
    let (first, rest) = xs.split_first()?;
    Some(rest.iter().fold(*first, |acc, &x| min2(acc, x)))
}

/// Ordering of floats as Python's sort sees them (NaN compares equal to everything).
pub fn cmp_f64(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// Ordering of float pairs (Python tuples).
pub fn cmp_pair(a: &(f64, f64), b: &(f64, f64)) -> Ordering {
    match cmp_f64(a.0, b.0) {
        Ordering::Equal if a.0 == b.0 => cmp_f64(a.1, b.1),
        other => other,
    }
}

/// f-string `f"{x:.{digits}f}"`.
pub fn fixed(x: f64, digits: usize) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    format!("{:.*}", digits, x)
}

/// Python's `int(x)` of a float as JSON: an integer, or a float beyond the 64-bit range (where
/// Python writes a long integer that JSON readers take as a float anyway).
pub fn int_value(x: f64) -> Value {
    let t = x.trunc();
    if t.abs() < 9.2e18 {
        Value::from(t as i64)
    } else {
        Value::from(t)
    }
}

/// An integral float written as Python prints the int it converts to (`f"{int(x)}"`).
pub fn int_text(x: f64) -> String {
    let x = x.trunc();
    if x == 0.0 {
        return "0".into();
    }
    format!("{x:.0}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repr_and_str_match_python() {
        assert_eq!(float_repr(1.5e-5), "1.5e-05");
        assert_eq!(float_repr(123456789.0), "123456789.0");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(1.2345678901234568e17), "1.2345678901234568e+17");
        assert_eq!(float_repr(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(float_repr(-0.0), "-0.0");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(float_repr(20251020.0), "20251020.0");
        assert_eq!(py_str(&json!(2.5)), "2.5");
        assert_eq!(py_str(&json!(2)), "2");
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!(["a", 1])), "['a', 1]");
        assert_eq!(repr_str("1,5"), "'1,5'");
        assert_eq!(repr_str("it's"), "\"it's\"");
        assert_eq!(txt(Some(&json!(0))), "");
        assert_eq!(txt(Some(&json!("  x "))), "x");
    }

    #[test]
    fn arithmetic_errors_match_python() {
        assert_eq!(div(1.0, 0.0).unwrap_err().0, "float division by zero");
        assert_eq!(sqrt(-1.0).unwrap_err().0, "math domain error");
        assert_eq!(pow(1e200, 2.0).unwrap_err().0, POW_OVERFLOW);
        assert_eq!(
            pow(0.0, -1.0).unwrap_err().0,
            "0.0 cannot be raised to a negative power"
        );
        assert_eq!(floordiv(7.5, 2.0).unwrap(), 3.0);
        assert_eq!(floordiv(-7.5, 2.0).unwrap(), -4.0);
        assert_eq!(
            to_float(&json!("1,5")).unwrap_err().0,
            "could not convert string to float: '1,5'"
        );
        assert_eq!(round_int(2.5).unwrap(), 2);
        assert_eq!(round_int(3.5).unwrap(), 4);
        assert_eq!(max2(0.0, f64::NAN), 0.0);
    }
}
