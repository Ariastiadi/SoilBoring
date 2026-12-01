//! 02 Survey: GNSS point and logsheet, topographic points, traverse, levelling, benchmarks.

use serde_json::Value;

use super::{fx, n, pts, r, rd, rows, strings, txt, Ordered};
use crate::calc::py;
use crate::calcbase::{
    axis, chart, float, int, item, num, py_sum, s, series, table, Calc, CalcError, CalcResult,
    Data, Item,
};
use crate::geo;

// --------------------------------------------------------------------------- angles

/// The numbers of `(-?\d+(?:[.,]\d+)?)` found in the text, left to right.
fn find_numbers(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut j = i;
        if chars[j] == '-' {
            j += 1;
        }
        let digits_start = j;
        while j < chars.len() && chars[j].is_ascii_digit() {
            j += 1;
        }
        if j == digits_start {
            i += 1;
            continue;
        }
        if j + 1 < chars.len()
            && (chars[j] == '.' || chars[j] == ',')
            && chars[j + 1].is_ascii_digit()
        {
            j += 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
        }
        out.push(chars[i..j].iter().collect());
        i = j;
    }
    out
}

/// Decimal degrees from text such as `6°08'02.75"S`, `6 8 2.75 LS`, `-6.134` or `106°53'37" E`.
/// `positive`/`negative` are the hemisphere letters ("N"/"S" or "E"/"W"; LS and BB, the
/// Indonesian south and west, also count as negative).
pub fn parse_angle(
    text: Option<&Value>,
    positive: &str,
    negative: &str,
) -> CalcResult<Option<f64>> {
    let _ = positive;
    let text = match text {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(t)) if t.is_empty() => return Ok(None),
        Some(t) => t,
    };
    if let Some(v) = num(Some(text)) {
        return Ok(Some(v));
    }
    let up = py::strip(&py::py_str(text))
        .to_uppercase()
        .replace('′', "'")
        .replace('″', "\"");
    let mut parts = Vec::new();
    for p in find_numbers(&up) {
        parts.push(py::to_float(&Value::String(p.replace(',', ".")))?);
    }
    if parts.is_empty() || parts.len() > 3 {
        return Err(CalcError::new(
            "Enter coordinates as degrees, minutes and seconds with N/S or E/W, or as decimal degrees",
        ));
    }
    let d = parts[0].abs();
    let m = parts.get(1).copied().unwrap_or(0.0);
    let sec = parts.get(2).copied().unwrap_or(0.0);
    if m >= 60.0 || sec >= 60.0 || m < 0.0 || sec < 0.0 {
        return Err(CalcError::new("Minutes and seconds must be below 60"));
    }
    let mut out = d + m / 60.0 + sec / 3600.0;
    let letters: String = up.chars().filter(|c| c.is_ascii_uppercase()).collect();
    let neg_letters: Vec<&str> = match negative {
        "S" => vec!["S", "LS"],
        "W" => vec!["W", "BB"],
        other => vec![other],
    };
    if parts[0] < 0.0
        || neg_letters
            .iter()
            .any(|x| letters.ends_with(x) || letters.starts_with(x))
    {
        out = -out;
    }
    Ok(Some(out))
}

/// Latitude, longitude, DMS, UTM zone, easting and northing of a point, for the values list.
fn coord_values(lat: Option<f64>, lon: Option<f64>) -> CalcResult<Vec<Item>> {
    let (Some(lat), Some(lon)) = (lat, lon) else {
        return Ok(Vec::new());
    };
    let utm = geo::to_utm(lat, lon, None)
        .map_err(|_| CalcError::new("The coordinates are outside the valid range"))?;
    Ok(vec![
        item("Latitude", rd(lat, 8), "°"),
        item("Longitude", rd(lon, 8), "°"),
        item("Latitude (DMS)", s(geo::dms(lat, "N", "S")), ""),
        item("Longitude (DMS)", s(geo::dms(lon, "E", "W")), ""),
        item("UTM zone", s(format!("{}{}", utm.zone, utm.hemisphere)), ""),
        item("Easting", float(utm.easting), "m"),
        item("Northing", float(utm.northing), "m"),
    ])
}

/// 02.01 GNSS point description: approximate position to decimal degrees and UTM.
pub fn gps_point(data: &Data) -> CalcResult<Value> {
    let lat = parse_angle(data.get("latitude"), "N", "S")?;
    let lon = parse_angle(data.get("longitude"), "E", "W")?;
    let mut values = coord_values(lat, lon)?;
    let has_coords = !values.is_empty();
    if let Some(h) = num(data.get("ellipsoid_height")) {
        values.push(item("Ellipsoid height", float(h), "m"));
    }
    if values.is_empty() {
        return Ok(Calc {
            notes: strings(&["Enter the approximate latitude and longitude to convert them."]),
            method: "Point description".into(),
            ..Default::default()
        }
        .to_value());
    }
    // Python showed the ellipsoid height as the latitude (or failed) when only one coordinate
    // was given; the summary shows the coordinates only when both are converted.
    let (lat_v, lon_v) = if has_coords {
        (values[0].value.clone(), values[1].value.clone())
    } else {
        (Value::Null, Value::Null)
    };
    Ok(Calc {
        summary: vec![item("Latitude", lat_v, "°"), item("Longitude", lon_v, "°")],
        values,
        notes: strings(&["The approximate position is converted on WGS84; the final coordinates come from the GNSS processing."]),
        method: "Point description".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- dates

const OUT_OF_RANGE: &str = "date value out of range";

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(y) => 29,
        _ => 28,
    }
}

/// Python's `date.toordinal()` (1 for 0001-01-01).
fn ymd_to_ord(y: i64, m: i64, d: i64) -> i64 {
    let yb = y - 1;
    let before_year = yb * 365 + yb / 4 - yb / 100 + yb / 400;
    let before_month: i64 = (1..m).map(|mm| days_in_month(y, mm)).sum();
    before_year + before_month + d
}

/// Python's `date.fromordinal()`.
fn ord_to_ymd(ord: i64) -> (i64, i64, i64) {
    // proleptic Gregorian: 400-year cycles of 146097 days (Python's _ord2ymd)
    let n = ord - 1;
    let (n400, n) = (n.div_euclid(146097), n.rem_euclid(146097));
    let (n100, n) = (n / 36524, n % 36524);
    let (n4, n) = (n / 1461, n % 1461);
    let (n1, n) = (n / 365, n % 365);
    let year = n400 * 400 + n100 * 100 + n4 * 4 + n1 + 1;
    if n1 == 4 || n100 == 4 {
        return (year - 1, 12, 31);
    }
    let mut month = 1;
    let mut day = n + 1;
    while month < 12 && day > days_in_month(year, month) {
        day -= days_in_month(year, month);
        month += 1;
    }
    (year, month, day)
}

fn digits(bytes: &[u8], at: usize, count: usize) -> Option<i64> {
    let slice = bytes.get(at..at + count)?;
    if !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        slice
            .iter()
            .fold(0i64, |acc, b| acc * 10 + i64::from(b - b'0')),
    )
}

/// Python 3.13 `date.fromisoformat`: YYYY-MM-DD, YYYYMMDD and the ISO week forms
/// YYYY-Www[-D] / YYYYWww[D].
fn parse_iso_date(text: &str) -> Option<(i64, i64, i64)> {
    let b = text.as_bytes();
    if !matches!(b.len(), 7 | 8 | 10) {
        return None;
    }
    let year = digits(b, 0, 4)?;
    let mut p = 4;
    let sep = b.get(p) == Some(&b'-');
    if sep {
        p += 1;
    }
    let (y, m, d) = if b.get(p) == Some(&b'W') {
        p += 1;
        let week = digits(b, p, 2)?;
        p += 2;
        let day = if p < b.len() {
            if sep {
                if b.get(p) != Some(&b'-') {
                    return None;
                }
                p += 1;
            }
            digits(b, p, 1)?
        } else {
            1
        };
        if year == 0 {
            return None;
        }
        if !(1..53).contains(&week) {
            let first_weekday = (ymd_to_ord(year, 1, 1) + 6) % 7;
            if !(week == 53 && (first_weekday == 3 || (first_weekday == 2 && is_leap(year)))) {
                return None;
            }
        }
        if !(1..8).contains(&day) {
            return None;
        }
        let first_day = ymd_to_ord(year, 1, 1);
        let first_weekday = (first_day + 6) % 7;
        let mut monday = first_day - first_weekday;
        if first_weekday > 3 {
            monday += 7;
        }
        ord_to_ymd(monday + (week - 1) * 7 + day - 1)
    } else {
        let month = digits(b, p, 2)?;
        p += 2;
        if sep {
            if b.get(p) != Some(&b'-') {
                return None;
            }
            p += 1;
        }
        (year, month, digits(b, p, 2)?)
    };
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

/// A naive datetime as microseconds since the start of ordinal day 0.
type Micros = i128;

const US_PER_DAY: i128 = 86_400_000_000;

fn micros_to_parts(us: Micros) -> (i64, i64, i64, i64, i64) {
    let ord = us.div_euclid(US_PER_DAY) as i64;
    let rest = us.rem_euclid(US_PER_DAY) / 1_000_000;
    let (y, m, d) = ord_to_ymd(ord);
    (y, m, d, (rest / 3600) as i64, (rest % 3600 / 60) as i64)
}

fn in_range(us: Micros) -> bool {
    let min = i128::from(ymd_to_ord(1, 1, 1)) * US_PER_DAY;
    let max = (i128::from(ymd_to_ord(9999, 12, 31)) + 1) * US_PER_DAY;
    (min..max).contains(&us)
}

/// `timedelta(hours=x)` in microseconds, rounded as CPython rounds float arguments.
fn hours_delta(x: f64) -> CalcResult<Micros> {
    if !x.is_finite() || x.abs() > 1e15 {
        return Err(CalcError::new(OUT_OF_RANGE));
    }
    let ip = x.trunc();
    let fp = x - ip;
    let mut us: i128 = (ip as i128) * 3_600_000_000;
    if fp != 0.0 {
        let y = fp * 3.6e9;
        let yi = y.trunc();
        us += yi as i128;
        let leftover = y - yi;
        let mut whole = leftover.round();
        if (whole - leftover).abs() == 0.5 {
            let odd = (us & 1) as f64;
            whole = 2.0 * ((leftover + odd) * 0.5).round() - odd;
        }
        us += whole as i128;
    }
    if us.abs() > 999_999_999i128 * US_PER_DAY {
        return Err(CalcError::new(OUT_OF_RANGE));
    }
    Ok(us)
}

/// `re.match(r"^\s*(\d{1,2})[:.](\d{2})(?:[:.](\d{2}))?\s*$", clock)`: hour, minute, second.
fn parse_clock(clock: &str) -> Option<(i64, i64, Option<i64>)> {
    let t = clock.trim_start_matches(py::is_py_space);
    let t = t.trim_end_matches(py::is_py_space);
    let b: Vec<char> = t.chars().collect();
    let is_sep = |c: Option<&char>| matches!(c, Some(':') | Some('.'));
    let digit = |i: usize| {
        b.get(i)
            .filter(|c| c.is_ascii_digit())
            .map(|c| i64::from(*c as u8 - b'0'))
    };
    let (hour, mut p) = match (digit(0), digit(1)) {
        (Some(a), Some(bb)) if is_sep(b.get(2)) => (a * 10 + bb, 3),
        (Some(a), _) if is_sep(b.get(1)) => (a, 2),
        _ => return None,
    };
    let minute = digit(p)? * 10 + digit(p + 1)?;
    p += 2;
    if p == b.len() {
        return Some((hour, minute, None));
    }
    if is_sep(b.get(p)) && p + 3 == b.len() {
        let second = digit(p + 1)? * 10 + digit(p + 2)?;
        return Some((hour, minute, Some(second)));
    }
    None
}

fn local_dt(day: Option<&Value>, clock: Option<&Value>) -> CalcResult<Option<Micros>> {
    if !py::truthy(day) || !py::truthy(clock) {
        return Ok(None);
    }
    let (Some(day), Some(clock)) = (day, clock) else {
        return Ok(None);
    };
    let Some((hour, minute, second)) =
        parse_clock(&py::py_str(clock)).filter(|(h, m, _)| *h <= 23 && *m <= 59)
    else {
        return Err(CalcError::new("Enter the time as HH:MM"));
    };
    let Some((y, m, d)) = parse_iso_date(&py::py_str(day)) else {
        return Err(CalcError::new("Enter the date as YYYY-MM-DD"));
    };
    let second = second.unwrap_or(0);
    if second > 59 {
        return Err(CalcError::new("second must be in 0..59"));
    }
    let secs = i128::from(hour * 3600 + minute * 60 + second);
    Ok(Some(
        i128::from(ymd_to_ord(y, m, d)) * US_PER_DAY + secs * 1_000_000,
    ))
}

fn utc_values(
    local: Micros,
    offset_us: Micros,
    label: &str,
    doy_label: &str,
) -> CalcResult<Vec<Item>> {
    let utc = local - offset_us;
    if !in_range(utc) {
        return Err(CalcError::new(OUT_OF_RANGE));
    }
    let (y, m, d, hh, mm) = micros_to_parts(utc);
    let yday = ymd_to_ord(y, m, d) - ymd_to_ord(y, 1, 1) + 1;
    Ok(vec![
        item(label, s(format!("{y}-{m:02}-{d:02} {hh:02}:{mm:02}")), ""),
        item(doy_label, int(yday), ""),
    ])
}

/// 02.01 GNSS observation logsheet: UTC times, day of year, session length.
pub fn gps_logsheet(data: &Data) -> CalcResult<Value> {
    let offset = num(data.get("utc_offset")).unwrap_or(7.0);
    let start = local_dt(data.get("start_date"), data.get("start_time"))?;
    let end_day = if py::truthy(data.get("end_date")) {
        data.get("end_date")
    } else {
        data.get("start_date")
    };
    let end = local_dt(end_day, data.get("end_time"))?;
    let mut values: Vec<Item> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut duration = None;
    if let Some(start) = start {
        values.extend(utc_values(
            start,
            hours_delta(offset)?,
            "Start (UTC)",
            "Day of year (UTC)",
        )?);
    }
    if let Some(end) = end {
        values.extend(utc_values(
            end,
            hours_delta(offset)?,
            "End (UTC)",
            "Day of year at the end (UTC)",
        )?);
    }
    if let (Some(start), Some(end)) = (start, end) {
        let secs = ((end - start) / 1_000_000) as f64;
        let d = secs / 3600.0;
        if d <= 0.0 {
            return Err(CalcError::new("The session must end after it starts"));
        }
        duration = Some(d);
        values.push(item("Session duration", r(Some(d), 4), "h"));
    }
    if let (Some(hb), Some(ha)) = (
        num(data.get("antenna_height_before")),
        num(data.get("antenna_height_after")),
    ) {
        let diff = (ha - hb) * 1000.0;
        values.push(item(
            "Antenna height difference",
            if diff != 0.0 {
                r(Some(diff), 3)
            } else {
                float(0.0)
            },
            "mm",
        ));
        if diff.abs() > 2.0 {
            notes.push("The antenna height before and after the session differs by more than two millimetres; check the measurement.".into());
        }
    }
    let lat = parse_angle(data.get("latitude"), "N", "S")?;
    let lon = parse_angle(data.get("longitude"), "E", "W")?;
    values.extend(coord_values(lat, lon)?);
    if values.is_empty() {
        return Err(CalcError::new(
            "Enter the session start and end or the approximate position",
        ));
    }
    notes.push(
        "UTC = local time − UTC offset; the day of year is counted from the UTC date.".into(),
    );
    Ok(Calc {
        summary: vec![item("Session duration", r(duration, 4), "h")],
        values,
        notes,
        method: "GNSS static session log".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- topography

/// 02.02 topographic detail points: statistics and a plan by feature code.
pub fn topographic(data: &Data) -> CalcResult<Value> {
    struct P {
        name: String,
        e: f64,
        n: f64,
        z: Option<f64>,
        code: String,
    }
    let mut points: Vec<P> = Vec::new();
    for row in rows(data, "points")? {
        let (Some(e), Some(nn)) = (n(row, "easting"), n(row, "northing")) else {
            continue;
        };
        let code = {
            let c = txt(row, "code");
            if c.is_empty() {
                "-".to_string()
            } else {
                c
            }
        };
        points.push(P {
            name: txt(row, "point"),
            e,
            n: nn,
            z: n(row, "elevation"),
            code,
        });
    }
    if points.is_empty() {
        return Err(CalcError::new(
            "Enter at least one point with easting and northing",
        ));
    }
    let es: Vec<f64> = points.iter().map(|p| p.e).collect();
    let ns: Vec<f64> = points.iter().map(|p| p.n).collect();
    let zs: Vec<f64> = points.iter().filter_map(|p| p.z).collect();
    let mut codes: Ordered<Vec<(f64, f64)>> = Ordered::default();
    for p in &points {
        codes.entry(&p.code, Vec::new).push((p.e, p.n));
    }
    let mut ranked: Vec<&(String, Vec<(f64, f64)>)> = codes.items.iter().collect();
    ranked.sort_by_key(|(_, xys)| std::cmp::Reverse(xys.len()));
    let mut plan_series: Vec<Value> = ranked
        .iter()
        .take(7)
        .map(|(code, xys)| series(code, &pts(xys), "points", false))
        .collect();
    let rest: Vec<(f64, f64)> = ranked
        .iter()
        .skip(7)
        .flat_map(|(_, xys)| xys.iter().copied())
        .collect();
    if !rest.is_empty() {
        plan_series.push(series("Other codes", &pts(&rest), "points", false));
    }
    let range = |xs: &[f64]| py::max_of(xs).unwrap_or(0.0) - py::min_of(xs).unwrap_or(0.0);
    let count = points.len() as i64;
    let mut values = vec![
        item("Points", int(count), ""),
        item("Easting range", r(Some(range(&es)), 5), "m"),
        item("Northing range", r(Some(range(&ns)), 5), "m"),
    ];
    let (low, high) = (py::min_of(&zs), py::max_of(&zs));
    if let (Some(lo), Some(hi)) = (low, high) {
        values.push(item("Lowest elevation", float(lo), "m"));
        values.push(item("Highest elevation", float(hi), "m"));
    }
    let mut names: Vec<&str> = points
        .iter()
        .filter(|p| !p.name.is_empty())
        .map(|p| p.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let unnamed = points.iter().filter(|p| p.name.is_empty()).count();
    let dup = points.len() as i64 - names.len() as i64 - unnamed as i64;
    let mut notes = Vec::new();
    if dup > 0 {
        notes.push("Some point numbers are used more than once; check the list.".to_string());
    }
    Ok(Calc {
        summary: vec![
            item("Points", int(count), ""),
            item("Lowest elevation", low.map_or(Value::Null, float), "m"),
            item("Highest elevation", high.map_or(Value::Null, float), "m"),
        ],
        values,
        tables: vec![table(
            "Points per feature code",
            &["Code", "Points"],
            ranked
                .iter()
                .map(|(code, xys)| vec![s(code), int(xys.len() as i64)])
                .collect(),
            None,
            None,
        )],
        charts: vec![chart(
            "Detail point plan",
            axis("Easting (m)", false, false),
            axis("Northing (m)", false, false),
            plan_series,
        )],
        notes,
        method: "Detail point list".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- traverse

/// Angle in degrees as `123° 04' 05.0"`.
fn dms_angle(deg: f64, sec_digits: i32) -> CalcResult<String> {
    let sign = if deg < 0.0 { "-" } else { "" };
    let total = crate::calcbase::py_round(deg.abs() * 3600.0, sec_digits);
    // Python ints: d and m are whole numbers of any size, kept here as integral floats
    let d = py::floordiv(total, 3600.0)?;
    py::int_of(d)?;
    let m = py::floordiv(total - d * 3600.0, 60.0)?;
    py::int_of(m)?;
    let sec = total - d * 3600.0 - m * 60.0;
    let digits = sec_digits as usize;
    let minutes = py::int_text(m);
    let minutes = if minutes.len() < 2 {
        format!("0{minutes}")
    } else {
        minutes
    };
    Ok(format!(
        "{sign}{}° {minutes}' {:0width$.prec$}\"",
        py::int_text(d),
        sec,
        width = 3 + digits,
        prec = digits
    ))
}

fn norm360(a: f64) -> CalcResult<f64> {
    let a = py::fmod(a, 360.0)?;
    Ok(if a < 0.0 { a + 360.0 } else { a })
}

fn norm180(a: f64) -> CalcResult<f64> {
    let a = norm360(a)?;
    Ok(if a > 180.0 { a - 360.0 } else { a })
}

fn azimuth(e1: f64, n1: f64, e2: f64, n2: f64) -> CalcResult<f64> {
    if e1 == e2 && n1 == n2 {
        return Err(CalcError::new(
            "Two control points have the same coordinates",
        ));
    }
    norm360((e2 - e1).atan2(n2 - n1).to_degrees())
}

fn station_angle(row: &super::Row) -> Option<f64> {
    let (d, m, sec) = (n(row, "angle_d"), n(row, "angle_m"), n(row, "angle_s"));
    if d.is_none() && m.is_none() && sec.is_none() {
        return None;
    }
    Some(py::or(d, 0.0) + py::or(m, 0.0) / 60.0 + py::or(sec, 0.0) / 3600.0)
}

struct Station {
    name: String,
    beta: Option<f64>,
    beta_adj: Option<f64>,
    az: Option<f64>,
    d: Option<f64>,
}

/// 02.02 traverse (polygon): angular closure on azimuths, Bowditch (compass rule) adjustment.
pub fn traverse(data: &Data) -> CalcResult<Value> {
    let p = |key: &str, label: &str| crate::calcbase::need(data, key, label);
    let closed = py::eq_str(data.get("traverse_type"), "closed");
    let sign = if py::eq_str(data.get("angle_direction"), "left") {
        -1.0
    } else {
        1.0
    };
    let ref_e = p("start_ref_e", "Backsight reference easting")?;
    let ref_n = p("start_ref_n", "Backsight reference northing")?;
    let e0 = p("start_e", "Start station easting")?;
    let n0 = p("start_n", "Start station northing")?;
    let a0 = azimuth(ref_e, ref_n, e0, n0)?;
    let (e_end, n_end, a_end) = if closed {
        (e0, n0, norm360(a0 + 180.0)?)
    } else {
        let e_end = p("end_e", "End station easting")?;
        let n_end = p("end_n", "End station northing")?;
        let fe = p("end_ref_e", "Foresight reference easting")?;
        let fnn = p("end_ref_n", "Foresight reference northing")?;
        (e_end, n_end, azimuth(e_end, n_end, fe, fnn)?)
    };
    let station_rows: Vec<&super::Row> = rows(data, "stations")?
        .into_iter()
        .filter(|row| station_angle(row).is_some() || n(row, "distance").is_some())
        .collect();
    if station_rows.is_empty() {
        return Err(CalcError::new(
            "Enter the stations with their angles and distances",
        ));
    }
    let angles: Vec<f64> = station_rows
        .iter()
        .filter_map(|row| station_angle(row))
        .collect();
    let count = angles.len();
    if count < 2 {
        return Err(CalcError::new("Enter at least two measured angles"));
    }
    let carried = a0
        + py_sum(
            &angles
                .iter()
                .map(|b| sign * b - sign * 180.0)
                .collect::<Vec<_>>(),
        );
    let f_ang = norm180(carried - a_end)? * 3600.0;
    let corr = -sign * f_ang / count as f64;
    let factor = num(data.get("angle_factor")).unwrap_or(10.0);
    let tol = factor * (count as f64).sqrt();
    let mut az = a0;
    let mut stations: Vec<Station> = Vec::new();
    for (i, row) in station_rows.iter().enumerate() {
        let beta = station_angle(row);
        let mut st = Station {
            name: txt(row, "station"),
            beta,
            beta_adj: None,
            az: None,
            d: None,
        };
        if let Some(beta) = beta {
            let beta_adj = beta + corr / 3600.0;
            az = norm360(az + sign * beta_adj - sign * 180.0)?;
            st.beta_adj = Some(beta_adj);
        }
        if let Some(d) = n(row, "distance") {
            if beta.is_none() && i > 0 {
                return Err(CalcError::new(
                    "Each station with a distance needs a measured angle",
                ));
            }
            if d <= 0.0 {
                return Err(CalcError::new("Distances must be greater than zero"));
            }
            st.az = Some(az);
            st.d = Some(d);
        }
        stations.push(st);
    }
    let legs: Vec<(f64, f64)> = stations
        .iter()
        .filter_map(|st| Some((st.az?, st.d?)))
        .collect();
    if legs.is_empty() {
        return Err(CalcError::new("Enter the distances between the stations"));
    }
    let total = py_sum(&legs.iter().map(|l| l.1).collect::<Vec<_>>());
    let mut de = Vec::with_capacity(legs.len());
    let mut dn = Vec::with_capacity(legs.len());
    for &(a, d) in &legs {
        de.push(d * py::sin(a.to_radians())?);
        dn.push(d * py::cos(a.to_radians())?);
    }
    let f_e = py_sum(&de) - (e_end - e0);
    let f_n = py_sum(&dn) - (n_end - n0);
    let f_l = f_e.hypot(f_n);
    let precision = if f_l > 1e-9 { Some(total / f_l) } else { None };
    let required = py::or(num(data.get("required_precision")), 6000.0);
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let (mut e, mut nn) = (e0, n0);
    let mut plan = vec![(e0, n0)];
    let mut k = 0;
    for st in &stations {
        let mut row: Vec<Value> = vec![
            s(&st.name),
            match st.beta {
                Some(b) => s(dms_angle(b, 1)?),
                None => s(""),
            },
            if st.beta.is_some() {
                r(Some(corr), 3)
            } else {
                Value::Null
            },
            match st.beta_adj {
                Some(b) => s(dms_angle(norm360(b)?, 1)?),
                None => s(""),
            },
            match st.az {
                Some(a) => s(dms_angle(a, 1)?),
                None => s(""),
            },
        ];
        let coords = [fx(Some(e), 3), fx(Some(nn), 3)];
        if let Some(d) = st.d {
            let ce = -f_e * d / total;
            let cn = -f_n * d / total;
            row.extend([
                fx(Some(d), 3),
                fx(Some(de[k]), 3),
                fx(Some(ce), 4),
                fx(Some(dn[k]), 3),
                fx(Some(cn), 4),
            ]);
            e += de[k] + ce;
            nn += dn[k] + cn;
            k += 1;
            plan.push((e, nn));
        } else {
            row.extend([
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
            ]);
        }
        row.extend(coords);
        out_rows.push(row);
    }
    let ang_ok = f_ang.abs() <= tol;
    let lin_ok = precision.is_none_or(|p| p >= required);
    let notes = strings(&[
        "Angular misclosure = start azimuth + Σ angles ∓ n·180° − closing azimuth; it is spread equally over the angles.",
        "Linear misclosure = √(fE² + fN²); fE and fN are spread in proportion to the leg lengths (Bowditch / compass rule).",
        "For a closed loop the last row is the start station again, with the angle that closes on the backsight reference.",
    ]);
    let mut ctrl = vec![(ref_e, ref_n), (e0, n0)];
    if !closed {
        ctrl.push((e_end, n_end));
    }
    let precision_v = match precision {
        Some(p) if p != 0.0 => int(py::round_int(p)?),
        _ => Value::Null,
    };
    let check = |ok: bool| {
        s(if ok {
            "Within tolerance"
        } else {
            "Exceeds tolerance"
        })
    };
    Ok(Calc {
        summary: vec![
            item("Angular misclosure", rd(f_ang, 1), "″"),
            item("Linear misclosure", rd(f_l, 4), "m"),
            item("Precision (1 : X)", precision_v.clone(), ""),
        ],
        values: vec![
            item("Angles", int(count as i64), ""),
            item("Start azimuth", s(dms_angle(a0, 1)?), ""),
            item("Closing azimuth", s(dms_angle(a_end, 1)?), ""),
            item("Angular misclosure", rd(f_ang, 1), "″"),
            item("Angular tolerance", r(Some(tol), 3), "″"),
            item("Angular check", check(ang_ok), ""),
            item("Misclosure in easting fE", rd(f_e, 4), "m"),
            item("Misclosure in northing fN", rd(f_n, 4), "m"),
            item("Linear misclosure", rd(f_l, 4), "m"),
            item("Total distance", r(Some(total), 6), "m"),
            item("Precision (1 : X)", precision_v, ""),
            item("Required precision (1 : X)", float(required), ""),
            item("Linear check", check(lin_ok), ""),
        ],
        tables: vec![table(
            "Adjusted traverse",
            &[
                "Station",
                "Measured angle",
                "Angle correction (″)",
                "Adjusted angle",
                "Azimuth",
                "Distance (m)",
                "ΔE (m)",
                "Correction E (m)",
                "ΔN (m)",
                "Correction N (m)",
                "Easting (m)",
                "Northing (m)",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![chart(
            "Traverse plan",
            axis("Easting (m)", false, false),
            axis("Northing (m)", false, false),
            vec![
                series("Adjusted traverse", &pts(&plan), "both", false),
                series("Control points", &pts(&ctrl), "points", false),
            ],
        )],
        notes,
        method: "Azimuth closure and Bowditch (compass rule) adjustment".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- levelling

struct LevelPoint {
    name: String,
    bs: Option<f64>,
    is: Option<f64>,
    fs: Option<f64>,
    rise: Option<f64>,
    fall: Option<f64>,
    rl: f64,
    setup: i64,
    dist: f64,
}

/// `_sum` of a column: Python's `sum()` of the filled values, the int 0 when none is filled.
fn column_sum(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let xs: Vec<f64> = values.flatten().collect();
    if xs.is_empty() {
        None
    } else {
        Some(py_sum(&xs))
    }
}

/// `round(_sum(...), 4)`: the int 0 for an empty column, as Python sends it.
fn round_sum(x: Option<f64>) -> Value {
    x.map_or(int(0), |v| rd(v, 4))
}

/// 02.02 levelling: rise and fall reduction, misclosure against c√K, proportional adjustment.
pub fn levelling(data: &Data) -> CalcResult<Value> {
    let Some(start) = num(data.get("start_elevation")) else {
        return Err(CalcError::new("Start benchmark elevation is required"));
    };
    let readings: Vec<&super::Row> = rows(data, "readings")?
        .into_iter()
        .filter(|row| {
            ["bs", "is_reading", "fs"]
                .iter()
                .any(|k| n(row, k).is_some())
        })
        .collect();
    if readings.len() < 2 {
        return Err(CalcError::new("Enter at least two rows of readings"));
    }
    if n(readings[0], "bs").is_none() {
        return Err(CalcError::new(
            "The first row must have a backsight on the start benchmark",
        ));
    }
    let mut prev = py::float_at(readings[0], "bs")?;
    let mut rl = start;
    let mut setup = 1i64;
    let mut points = vec![LevelPoint {
        name: txt(readings[0], "point"),
        bs: Some(prev),
        is: None,
        fs: None,
        rise: None,
        fall: None,
        rl,
        setup: 0,
        dist: 0.0,
    }];
    let mut cum_d = 0.0;
    let mut has_dist = true;
    for row in &readings[1..] {
        let (bs, is_, fs) = (n(row, "bs"), n(row, "is_reading"), n(row, "fs"));
        let Some(cur) = fs.or(is_) else {
            return Err(CalcError::new(
                "Each row after the first needs an intermediate sight or a foresight",
            ));
        };
        let diff = prev - cur;
        rl += diff;
        match n(row, "distance") {
            None => has_dist = false,
            Some(d) => cum_d += d,
        }
        points.push(LevelPoint {
            name: txt(row, "point"),
            bs,
            is: if fs.is_none() { is_ } else { None },
            fs,
            rise: (diff > 0.0).then_some(diff),
            fall: (diff < 0.0).then_some(-diff),
            rl,
            setup,
            dist: cum_d,
        });
        if let Some(bs) = bs {
            if fs.is_none() {
                return Err(CalcError::new(
                    "A row with a new backsight must also have the foresight of the change point",
                ));
            }
            prev = bs;
            setup += 1;
        } else {
            prev = cur;
        }
    }
    if n(readings[readings.len() - 1], "fs").is_none() {
        return Err(CalcError::new("The last row must be a foresight"));
    }
    let s_bs = column_sum(points.iter().map(|p| p.bs));
    let s_fs = column_sum(points.iter().map(|p| p.fs));
    let s_rise = column_sum(points.iter().map(|p| p.rise));
    let s_fall = column_sum(points.iter().map(|p| p.fall));
    // closure: `data.get("closure") or "loop"`
    let closure: Option<String> = match data.get("closure") {
        v if !py::truthy(v) => Some("loop".into()),
        Some(Value::String(t)) => Some(t.clone()),
        _ => None, // a non-text value equals none of the choices
    };
    let is = |name: &str| closure.as_deref() == Some(name);
    let end_known = if is("loop") {
        Some(start)
    } else {
        num(data.get("end_elevation"))
    };
    if is("link") && end_known.is_none() {
        return Err(CalcError::new(
            "Closing benchmark elevation is required for a levelling line between two benchmarks",
        ));
    }
    let misclose = match end_known {
        Some(end) if !is("open") => Some(rl - end),
        _ => None,
    };
    let total_km = if has_dist && cum_d > 0.0 {
        Some(cum_d / 1000.0)
    } else {
        None
    };
    let c_factor = num(data.get("allowable_factor")).unwrap_or(8.0);
    let allowable = match total_km {
        Some(k) => Some(c_factor * py::sqrt(k)?),
        None => None,
    };
    let setups = setup;
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut profile: Vec<(f64, f64)> = Vec::new();
    for (i, p) in points.iter().enumerate() {
        let corr = misclose.map(|m| {
            let frac = if has_dist && cum_d > 0.0 {
                p.dist / cum_d
            } else {
                p.setup as f64 / setups as f64
            };
            -m * frac
        });
        let adj = p.rl + py::or(corr, 0.0);
        out_rows.push(vec![
            s(&p.name),
            fx(p.bs, 3),
            fx(p.is, 3),
            fx(p.fs, 3),
            fx(p.rise, 3),
            fx(p.fall, 3),
            fx(Some(p.rl), 3),
            fx(corr, 4),
            fx(Some(adj), 3),
        ]);
        profile.push((if has_dist { p.dist } else { i as f64 }, adj));
    }
    let mut notes = strings(&[
        "Rise and fall method: ΣBS − ΣFS = ΣRise − ΣFall = last RL − first RL (arithmetic check).",
    ]);
    if misclose.is_some() {
        notes.push("The misclosure is distributed in proportion to the cumulative distance (or to the number of set-ups when distances are missing).".into());
    }
    if allowable.is_none() && misclose.is_some() {
        notes.push("Enter the distances to compare the misclosure with the allowable c√K.".into());
    }
    let z = |x: Option<f64>| x.unwrap_or(0.0);
    let arith_ok = ((z(s_bs) - z(s_fs)) - (z(s_rise) - z(s_fall))).abs() < 1e-6
        && ((z(s_bs) - z(s_fs)) - (rl - start)).abs() < 1e-6;
    let mut values: Vec<Item> = vec![
        item("ΣBS", round_sum(s_bs), "m"),
        item("ΣFS", round_sum(s_fs), "m"),
        item("ΣRise", round_sum(s_rise), "m"),
        item("ΣFall", round_sum(s_fall), "m"),
        item(
            "Arithmetic check",
            s(if arith_ok { "Correct" } else { "Error" }),
            "",
        ),
        item("Last reduced level", rd(rl, 4), "m"),
        item("Set-ups", int(setups), ""),
    ];
    if let Some(k) = total_km {
        values.push(item("Levelling distance", r(Some(k), 4), "km"));
    }
    if let Some(m) = misclose {
        values.push(item("Misclosure", rd(m * 1000.0, 2), "mm"));
    }
    if let Some(a) = allowable {
        values.push(item("Allowable misclosure", r(Some(a), 3), "mm"));
        let within = misclose.is_some_and(|m| (m * 1000.0).abs() <= a);
        values.push(item(
            "Closure check",
            s(if within {
                "Within tolerance"
            } else {
                "Exceeds tolerance"
            }),
            "",
        ));
    }
    Ok(Calc {
        summary: vec![
            item(
                "Misclosure",
                misclose.map_or(Value::Null, |m| rd(m * 1000.0, 2)),
                "mm",
            ),
            item("Allowable misclosure", r(allowable, 3), "mm"),
        ],
        values,
        tables: vec![table(
            "Level book (rise and fall)",
            &[
                "Point",
                "BS (m)",
                "IS (m)",
                "FS (m)",
                "Rise (m)",
                "Fall (m)",
                "Reduced level (m)",
                "Correction (m)",
                "Adjusted level (m)",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![chart(
            "Levelling profile",
            axis(
                if has_dist {
                    "Cumulative distance (m)"
                } else {
                    "Point number"
                },
                false,
                false,
            ),
            axis("Adjusted level (m)", false, false),
            vec![series("Adjusted level", &pts(&profile), "both", false)],
        )],
        notes,
        method: "Rise and fall reduction with proportional misclosure adjustment".into(),
        ..Default::default()
    }
    .to_value())
}

/// 02.03 benchmark description: distances, azimuths and height differences between the benchmarks.
pub fn benchmark(data: &Data) -> CalcResult<Value> {
    let bms: Vec<(String, f64, f64, Option<f64>)> = rows(data, "benchmarks")?
        .into_iter()
        .enumerate()
        .filter_map(|(i, row)| {
            let id = txt(row, "bm_id");
            let id = if id.is_empty() {
                format!("#{}", i + 1)
            } else {
                id
            };
            Some((
                id,
                n(row, "easting")?,
                n(row, "northing")?,
                n(row, "elevation"),
            ))
        })
        .collect();
    if bms.len() < 2 {
        return Err(CalcError::new(
            "Enter at least two benchmarks with coordinates",
        ));
    }
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    for i in 0..bms.len() {
        for j in i + 1..bms.len() {
            let (a, b) = (&bms[i], &bms[j]);
            let dist = (b.1 - a.1).hypot(b.2 - a.2);
            let az = if dist > 0.0 {
                dms_angle(azimuth(a.1, a.2, b.1, b.2)?, 0)?
            } else {
                String::new()
            };
            let dh = match (a.3, b.3) {
                (Some(za), Some(zb)) => Some(zb - za),
                _ => None,
            };
            out_rows.push(vec![s(&a.0), s(&b.0), fx(Some(dist), 3), s(az), fx(dh, 3)]);
        }
    }
    let count = bms.len() as i64;
    let plan: Vec<(f64, f64)> = bms.iter().map(|b| (b.1, b.2)).collect();
    Ok(Calc {
        summary: vec![item("Benchmarks", int(count), "")],
        values: vec![item("Benchmarks", int(count), "")],
        tables: vec![table(
            "Between benchmarks",
            &[
                "From",
                "To",
                "Horizontal distance (m)",
                "Azimuth",
                "Height difference (m)",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![chart(
            "Benchmark plan",
            axis("Easting (m)", false, false),
            axis("Northing (m)", false, false),
            vec![series("Benchmarks", &pts(&plan), "points", false)],
        )],
        method: "Grid distances and height differences".into(),
        ..Default::default()
    }
    .to_value())
}

#[cfg(test)]
mod date_tests {
    use super::*;

    #[test]
    fn iso_dates_like_python() {
        assert_eq!(parse_iso_date("2025-10-20"), Some((2025, 10, 20)));
        assert_eq!(parse_iso_date("20251020"), Some((2025, 10, 20)));
        assert_eq!(parse_iso_date("2025-W43-1"), Some((2025, 10, 20)));
        assert_eq!(parse_iso_date("2025W431"), Some((2025, 10, 20)));
        assert_eq!(parse_iso_date("2025-W43"), Some((2025, 10, 20)));
        assert_eq!(parse_iso_date("2025W43"), Some((2025, 10, 20)));
        assert_eq!(parse_iso_date("2025-W01"), Some((2024, 12, 30)));
        assert_eq!(parse_iso_date("2026-W53-1"), Some((2026, 12, 28)));
        assert_eq!(parse_iso_date("2015-W53-7"), Some((2016, 1, 3)));
        assert_eq!(parse_iso_date("2025102099"), Some((2025, 10, 20)));
        for bad in [
            "2025-W53-1",
            "2025-293",
            "2025-10",
            "2025-02-29",
            "0000-01-01",
            "2025-10-20T10:00",
            " 2025-10-20",
            "2025W43-1",
        ] {
            assert_eq!(parse_iso_date(bad), None, "{bad}");
        }
        assert_eq!(ord_to_ymd(ymd_to_ord(2024, 12, 31)), (2024, 12, 31));
        assert_eq!(ord_to_ymd(ymd_to_ord(2000, 2, 29)), (2000, 2, 29));
        assert_eq!(ord_to_ymd(1), (1, 1, 1));
        assert_eq!(ord_to_ymd(ymd_to_ord(9999, 12, 31)), (9999, 12, 31));
    }

    #[test]
    fn clock_like_python_regex() {
        assert_eq!(parse_clock(" 8:05 "), Some((8, 5, None)));
        assert_eq!(parse_clock("08.05.30"), Some((8, 5, Some(30))));
        assert_eq!(parse_clock("123:45"), None);
        assert_eq!(parse_clock("10:00:5"), None);
        assert_eq!(parse_clock("25:00"), Some((25, 0, None)));
        assert_eq!(hours_delta(0.1234567).unwrap(), 444_444_120);
    }

    #[test]
    fn numbers_like_python_findall() {
        assert_eq!(find_numbers("6°08'02,75\"S"), vec!["6", "08", "02,75"]);
        assert_eq!(find_numbers("-6 -8 1.5.3"), vec!["-6", "-8", "1.5", "3"]);
        assert_eq!(dms_angle(123.0681, 1).unwrap(), "123° 04' 05.2\"");
        assert_eq!(dms_angle(5.0 / 3600.0, 0).unwrap(), "0° 00' 005\"");
    }
}
