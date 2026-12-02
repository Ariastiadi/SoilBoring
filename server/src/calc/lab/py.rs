//! Python semantics the laboratory calculations rely on: `float()`, `str()`, truthiness,
//! `max()`/`min()` tie rules and the `math` module's domain errors. A calculation that would
//! raise `ValueError` or `ZeroDivisionError` in Python returns a [`CalcError`] with the same text.

use crate::calcbase::{fmt_g, parse_py_float, CalcError, CalcResult};
use serde_json::{Map, Value};

/// `ZeroDivisionError` of a float division.
pub const ZERO_DIV: &str = "float division by zero";
/// `ValueError` of the `math` functions.
pub const DOMAIN: &str = "math domain error";
/// Shown where Python would fail with an error other than `ValueError` or `ZeroDivisionError`
/// (an overflow, a missing key): the message `sheets.calculate` uses for an empty error text.
pub const NOT_CALCULABLE: &str = "The data cannot be calculated";

pub fn fail<T>(message: &str) -> CalcResult<T> {
    Err(CalcError::new(message))
}

/// `a / b` for floats: Python raises on a zero divisor instead of giving inf or NaN.
pub fn dv(a: f64, b: f64) -> CalcResult<f64> {
    if b == 0.0 {
        fail(ZERO_DIV)
    } else {
        Ok(a / b)
    }
}

/// `math.log10`.
pub fn log10(x: f64) -> CalcResult<f64> {
    if x.is_nan() {
        return Ok(x);
    }
    if x <= 0.0 {
        return fail(DOMAIN);
    }
    Ok(x.log10())
}

/// `math.log`.
pub fn ln(x: f64) -> CalcResult<f64> {
    if x.is_nan() {
        return Ok(x);
    }
    if x <= 0.0 {
        return fail(DOMAIN);
    }
    Ok(x.ln())
}

/// `math.sqrt`.
pub fn sqrt(x: f64) -> CalcResult<f64> {
    if x < 0.0 {
        return fail(DOMAIN);
    }
    Ok(x.sqrt())
}

/// `math.asin`.
pub fn asin(x: f64) -> CalcResult<f64> {
    if x.abs() > 1.0 {
        return fail(DOMAIN);
    }
    Ok(x.asin())
}

/// `math.sin`.
pub fn sin(x: f64) -> CalcResult<f64> {
    if x.is_infinite() {
        return fail(DOMAIN);
    }
    Ok(x.sin())
}

/// `math.cos`.
pub fn cos(x: f64) -> CalcResult<f64> {
    if x.is_infinite() {
        return fail(DOMAIN);
    }
    Ok(x.cos())
}

/// `math.tan`.
pub fn tan(x: f64) -> CalcResult<f64> {
    if x.is_infinite() {
        return fail(DOMAIN);
    }
    Ok(x.tan())
}

/// `x ** y` for floats (C `pow`, as CPython calls it), with Python's errors.
pub fn pw(x: f64, y: f64) -> CalcResult<f64> {
    if y == 0.0 {
        return Ok(1.0);
    }
    if x == 0.0 && y < 0.0 && y.is_finite() {
        return fail("0.0 cannot be raised to a negative power");
    }
    if x.is_finite() && x < 0.0 && y.is_finite() && y.fract() != 0.0 {
        // Python 3 returns a complex number here; no calculation expects one.
        return fail(NOT_CALCULABLE);
    }
    let out = x.powf(y);
    if out.is_infinite() && x.is_finite() && y.is_finite() {
        // OverflowError in Python (an internal error there).
        return fail(NOT_CALCULABLE);
    }
    Ok(out)
}

/// Python's `float(value)` on a JSON value read from the data (after `num()` accepted it).
pub fn py_float(value: Option<&Value>) -> CalcResult<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| CalcError::new(NOT_CALCULABLE)),
        Some(Value::String(s)) => parse_py_float(s).ok_or_else(|| {
            CalcError(format!(
                "could not convert string to float: {}",
                py_repr_str(s)
            ))
        }),
        Some(Value::Bool(b)) => Ok(if *b { 1.0 } else { 0.0 }),
        _ => fail(NOT_CALCULABLE),
    }
}

/// `float(row[key])`.
pub fn fget(row: &Map<String, Value>, key: &str) -> CalcResult<f64> {
    py_float(row.get(key))
}

/// Python truthiness of a JSON value (`None` for a missing key).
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

/// Python truthiness of an optional float (`x or ...`).
pub fn ftruthy(x: Option<f64>) -> bool {
    x.is_some_and(|v| v != 0.0)
}

/// `x or default` for an optional float.
pub fn f_or(x: Option<f64>, default: f64) -> f64 {
    match x {
        Some(v) if v != 0.0 => v,
        _ => default,
    }
}

/// `x or y` for optional floats.
pub fn f_or_opt(x: Option<f64>, y: Option<f64>) -> Option<f64> {
    if ftruthy(x) {
        x
    } else {
        y
    }
}

/// `value or fallback` for a JSON value: the value itself when truthy, else the fallback.
pub fn v_or(value: Option<&Value>, fallback: Value) -> Value {
    match value {
        Some(v) if truthy(Some(v)) => v.clone(),
        _ => fallback,
    }
}

/// Python's `repr()` of a float (shortest round trip, scientific below 1e-4 and from 1e16).
pub fn py_float_repr(x: f64) -> String {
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
    let sci = format!("{:e}", x);
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if negative { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let m = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
        let esign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{m}e{esign}{:02}", exp.abs());
    }
    let point = exp + 1; // digits before the decimal point
    let body = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if (point as usize) >= digits.len() {
        format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
    } else {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    };
    format!("{sign}{body}")
}

/// Python's `repr()` of a string.
pub fn py_repr_str(s: &str) -> String {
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
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => py_repr_str(s),
        other => py_str(other),
    }
}

/// Python's `str()` of a JSON value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) if n.is_f64() => py_float_repr(n.as_f64().unwrap_or(f64::NAN)),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(py_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python's `"{:.Ne}".format(x)`: exponent with a sign and at least two digits.
pub fn fmt_e(x: f64, precision: usize) -> String {
    if !x.is_finite() {
        return fmt_g(x);
    }
    let s = format!("{:.*e}", precision, x);
    let (mantissa, exp) = s.split_once('e').unwrap_or((s.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let sign = if exp < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exp.abs())
}

/// `str.capitalize()`.
pub fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect(),
    }
}

/// Index of `max(values)`: the first of equal maxima (Python replaces only on `>`).
pub fn argmax(values: &[f64]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, v) in values.iter().enumerate() {
        match best {
            None => best = Some(i),
            Some(b) if *v > values[b] => best = Some(i),
            _ => {}
        }
    }
    best
}

/// `max(values)` of floats (first of equal maxima); `None` for an empty list.
pub fn fmax(values: &[f64]) -> Option<f64> {
    argmax(values).map(|i| values[i])
}

/// `min(values)` of floats (Python replaces only on `<`); `None` for an empty list.
pub fn fmin(values: &[f64]) -> Option<f64> {
    let mut best: Option<f64> = None;
    for v in values {
        match best {
            None => best = Some(*v),
            Some(b) if *v < b => best = Some(*v),
            _ => {}
        }
    }
    best
}

/// `max(a, b)` of two floats: `b` only when it is greater.
pub fn max2(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// `min(a, b)` of two floats: `b` only when it is smaller.
pub fn min2(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// Python's ordering of floats for `sorted()`: NaN compares as equal (it never is `<`).
pub fn cmp_f(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

/// Lexicographic ordering of float pairs, as Python sorts tuples.
pub fn cmp_pair(a: &(f64, f64), b: &(f64, f64)) -> std::cmp::Ordering {
    cmp_f(a.0, b.0).then(cmp_f(a.1, b.1))
}

/// Python's `int(x)` of a float (truncation; saturating outside the i64 range).
pub fn py_int(x: f64) -> CalcResult<i64> {
    if x.is_nan() {
        return fail("cannot convert float NaN to integer");
    }
    if x.is_infinite() {
        return fail(NOT_CALCULABLE);
    }
    Ok(x.trunc() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repr_and_format_like_python() {
        assert_eq!(py_float_repr(2.0), "2.0");
        assert_eq!(py_float_repr(1e16), "1e+16");
        assert_eq!(py_float_repr(1e-5), "1e-05");
        assert_eq!(py_float_repr(0.0001), "0.0001");
        assert_eq!(
            py_float_repr(123456789012345678.0),
            "1.2345678901234568e+17"
        );
        assert_eq!(py_float_repr(-12.25), "-12.25");
        assert_eq!(py_float_repr(1234.5), "1234.5");
        assert_eq!(fmt_e(5.88e-3, 2), "5.88e-03");
        assert_eq!(fmt_e(1e100, 3), "1.000e+100");
        assert_eq!(py_repr_str("1,5"), "'1,5'");
        assert_eq!(py_repr_str("a'b"), "\"a'b\"");
        assert_eq!(py_str(&json!(3)), "3");
        assert_eq!(py_str(&json!([1, "a"])), "[1, 'a']");
        assert_eq!(capitalize("aXY"), "Axy");
    }

    #[test]
    fn float_conversion_errors() {
        assert_eq!(
            py_float(Some(&json!("1,5"))),
            Err(CalcError::new("could not convert string to float: '1,5'"))
        );
        assert_eq!(py_float(Some(&json!(" 2.5 "))), Ok(2.5));
        assert_eq!(dv(1.0, 0.0), Err(CalcError::new(ZERO_DIV)));
        assert_eq!(log10(0.0), Err(CalcError::new(DOMAIN)));
        assert_eq!(argmax(&[1.0, 3.0, 3.0]), Some(1));
    }
}
