//! Small helpers shared by the engineering modules: Python's float semantics (`max`/`min` of two
//! floats, `**`, `math.radians`/`math.degrees`, `math.hypot`), Python string whitespace, and the
//! form-input readers (`_val`/`_need`) of `eng_wall.py` and `eng_slope.py`.

use std::f64::consts::PI;

use serde_json::Value;

use crate::calcbase::{fmt_g, num, CalcError, CalcResult, Data};

/// Python `max(a, b)` for floats: `b` only when it is strictly greater (so `max(0.0, nan)` is 0.0).
pub fn pmax(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Python `min(a, b)` for floats: `b` only when it is strictly smaller.
pub fn pmin(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// Python `x ** y` for floats: the C library `pow`. The exponent goes through `black_box` so the
/// compiler cannot rewrite `pow(x, 2.0)` as `x * x`, which differs from the C `pow` in the last bit
/// for some inputs.
pub fn pw(x: f64, y: f64) -> f64 {
    x.powf(std::hint::black_box(y))
}

/// `math.radians` (CPython multiplies by the double `pi / 180`).
pub fn radians(x: f64) -> f64 {
    x * (PI / 180.0)
}

/// `math.degrees` (CPython multiplies by the double `180 / pi`).
pub fn degrees(x: f64) -> f64 {
    x * (180.0 / PI)
}

/// A power of two as an exact double (`ldexp(1.0, k)`).
fn pow2(k: i32) -> f64 {
    if k >= -1022 {
        f64::from_bits(((k + 1023) as u64) << 52)
    } else {
        f64::from_bits(1u64 << (k + 1074))
    }
}

/// The exponent `frexp` returns for a positive finite `x` (`x = m 2^e`, `0.5 <= m < 1`).
fn frexp_exp(x: f64) -> i32 {
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    if exp == 0 {
        // subnormal: scale into the normal range first
        frexp_exp(x * pow2(54)) - 54
    } else {
        exp - 1022
    }
}

/// `math.hypot(x, y)` exactly as CPython 3.12+ computes it (`vector_norm`: scaled, compensated
/// sum of squares with a final correction), which can differ from the C `hypot` in the last bit.
pub fn py_hypot(x: f64, y: f64) -> f64 {
    let mut vec = [x.abs(), y.abs()];
    let mut max = 0.0f64;
    let mut found_nan = false;
    for v in vec {
        found_nan |= v.is_nan();
        if v > max {
            max = v;
        }
    }
    vector_norm(&mut vec, max, found_nan)
}

fn vector_norm(vec: &mut [f64], max: f64, found_nan: bool) -> f64 {
    if max.is_infinite() {
        return max;
    }
    if found_nan {
        return f64::NAN;
    }
    if max == 0.0 || vec.len() <= 1 {
        return max;
    }
    let max_e = frexp_exp(max);
    if max_e < -1023 {
        for v in vec.iter_mut() {
            *v /= f64::MIN_POSITIVE;
        }
        return f64::MIN_POSITIVE * vector_norm(vec, max / f64::MIN_POSITIVE, found_nan);
    }
    let scale = pow2(-max_e);
    let (mut csum, mut frac1, mut frac2) = (1.0f64, 0.0f64, 0.0f64);
    for &v in vec.iter() {
        let x = v * scale;
        let (hi, lo) = (x * x, x.mul_add(x, -(x * x)));
        let s_hi = csum + hi;
        let s_lo = (csum - s_hi) + hi;
        csum = s_hi;
        frac1 += lo;
        frac2 += s_lo;
    }
    let mut h = (csum - 1.0 + (frac1 + frac2)).sqrt();
    let (p_hi, p_lo) = (-h * h, (-h).mul_add(h, -(-h * h)));
    let s_hi = csum + p_hi;
    let s_lo = (csum - s_hi) + p_hi;
    csum = s_hi;
    frac1 += p_lo;
    frac2 += s_lo;
    let x = csum - 1.0 + (frac1 + frac2);
    h += x / (2.0 * h);
    h / scale
}

/// Python's `str.isspace` for one character (Rust's `is_whitespace` plus the ASCII separators
/// U+001C..U+001F that Python also treats as whitespace).
pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `str.strip()`.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(py_isspace)
}

/// Python's `str.split()` without arguments.
pub fn py_split(text: &str) -> Vec<&str> {
    text.split(py_isspace).filter(|p| !p.is_empty()).collect()
}

/// Python truthiness of a JSON value (`None`, `False`, `0`, `""`, `[]` and `{}` are false).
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

/// `str(inputs.get(key) or default)`, for comparing a choice with fixed words. A value that is
/// not a string can never equal one of those words, so its JSON text stands in for `str()`.
pub fn choice(data: &Data, key: &str, default: &str) -> String {
    let value = data.get(key);
    if !truthy(value) {
        return default.to_string();
    }
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => default.to_string(),
    }
}

/// `raw in (None, "")`.
fn blank(raw: Option<&Value>) -> bool {
    match raw {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        _ => false,
    }
}

/// `_val` of `eng_wall.py` / `eng_slope.py`: an optional form number with a default and limits.
pub fn val(
    data: &Data,
    key: &str,
    label: &str,
    default: Option<f64>,
    lo: Option<f64>,
    hi: Option<f64>,
    required: bool,
) -> CalcResult<Option<f64>> {
    let raw = data.get(key);
    let mut value = num(raw);
    if !blank(raw) && value.is_none() {
        return Err(CalcError(format!("{label} must be a number")));
    }
    if value.is_none() {
        if default.is_none() && required {
            return Err(CalcError(format!("{label} is required")));
        }
        value = default;
    }
    let Some(v) = value else {
        return Ok(None);
    };
    if let Some(lo) = lo {
        if v < lo {
            return Err(CalcError(format!("{label} must be at least {}", fmt_g(lo))));
        }
    }
    if let Some(hi) = hi {
        if v > hi {
            return Err(CalcError(format!("{label} must be at most {}", fmt_g(hi))));
        }
    }
    Ok(Some(v))
}

/// `_need`: [`val`] for a value that must be present (given or defaulted).
pub fn need(
    data: &Data,
    key: &str,
    label: &str,
    default: Option<f64>,
    lo: Option<f64>,
    hi: Option<f64>,
) -> CalcResult<f64> {
    val(data, key, label, default, lo, hi, true)?
        .ok_or_else(|| CalcError(format!("{label} is required")))
}

/// Order-preserving `_unique` of notes.
pub fn unique(notes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in notes {
        if !out.contains(n) {
            out.push(n.clone());
        }
    }
    out
}

/// A float table cell; non-finite values become null, as `calcbase.table` rounds them to `None`.
pub fn cell(x: f64) -> Value {
    if x.is_finite() {
        Value::from(x)
    } else {
        Value::Null
    }
}

/// An optional float table cell.
pub fn cell_opt(x: Option<f64>) -> Value {
    x.map_or(Value::Null, cell)
}

/// Python's `round(x, 3)` (the drawing helper `_r` of the wall and slope modules).
pub fn r3(x: f64) -> f64 {
    crate::calcbase::py_round(x, 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypot_matches_cpython() {
        // Values printed by CPython 3.13: repr(math.hypot(x, y)).
        let cases = [
            (3.0, 4.0, 5.0),
            (1.0, 1.0, std::f64::consts::SQRT_2),
            (0.0, 0.0, 0.0),
            (-7.5, 0.0, 7.5),
        ];
        for (x, y, want) in cases {
            assert_eq!(py_hypot(x, y), want);
        }
        assert!(py_hypot(f64::NAN, 1.0).is_nan());
        assert_eq!(py_hypot(f64::INFINITY, f64::NAN), f64::INFINITY);
    }

    #[test]
    fn python_whitespace() {
        assert_eq!(py_strip("\u{1c} sp-sm \t"), "sp-sm");
        assert_eq!(py_split(" 1  2\t3 "), vec!["1", "2", "3"]);
    }

    #[test]
    fn python_min_max() {
        assert_eq!(pmax(0.0, f64::NAN), 0.0);
        assert!(pmax(f64::NAN, 0.0).is_nan());
        assert_eq!(pmin(5.0, 3.0), 3.0);
    }
}
