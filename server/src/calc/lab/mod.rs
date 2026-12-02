//! Laboratory test calculations (port of `backend/app/calc_lab.py`): raw readings in, results out.
//!
//! One pure function per test. Each takes the cleaned worksheet data (numbers as floats or
//! null, selects as strings, item tables as lists of row objects) and returns the shared result
//! object of [`crate::calcbase`] with a `lab` object whose keys are the result fields of that test.
//!
//! Units: masses in g, lengths in mm or cm as labelled, stresses in kPa (inputs in kg/cm² are
//! converted with 1 kg/cm² = 98.0665 kPa), unit weights in kN/m³ (γ = ρ · 9.81), densities in
//! g/cm³. Where the laboratory templates deviate from the ASTM / SNI method the standard method
//! is the default and the template's way is offered as an option of the worksheet.

mod aggregate;
mod basic;
mod compaction;
mod consolidation;
pub mod py;
mod strength;

pub use aggregate::{la_abrasion, slake_durability, soundness, Grading, LA_GRADINGS};
pub use basic::{atterberg, grain_size, moisture, specific_gravity};
pub use compaction::{cbr_lab, compaction, STD_STRESS};
pub use consolidation::{
    casagrande_t50, consolidation, preconsolidation, swelling, taylor_t90, Preconsolidation,
    TimeFit,
};
pub use strength::{direct_shear, triaxial, triaxial_cu, ucs};

use crate::calc::CalcFn;
use crate::calcbase::{num, opt, py_round, py_sum, series_xy, CalcError, CalcResult, Data};
use py::{dv, fail, log10, pw, truthy};
use serde_json::{Map, Value};

/// A row of an item table.
pub type Row = Map<String, Value>;

pub const KPA_PER_KGCM2: f64 = 98.0665;
/// kN/m³; unit weight γ = ρ (g/cm³) · 9.81.
pub const GAMMA_W: f64 = 9.81;
pub const IN_MM: f64 = 25.4;
pub const MAX_SPECIMENS: usize = 4;

/// Newtons per unit of the proving ring factor.
pub fn ring_n(unit: &str) -> Option<f64> {
    match unit {
        "kN" => Some(1000.0),
        "kgf" => Some(9.80665),
        "lbf" => Some(4.4482216),
        _ => None,
    }
}

/// Density of water (g/cm³) at 15, 16, …, 35 °C.
pub const WATER_DENSITY: [f64; 21] = [
    0.99910, 0.99894, 0.99877, 0.99859, 0.99840, 0.99821, 0.99799, 0.99777, 0.99754, 0.99730,
    0.99705, 0.99679, 0.99652, 0.99624, 0.99595, 0.99565, 0.99534, 0.99503, 0.99470, 0.99437,
    0.99403,
];
/// Dynamic viscosity of water (poise) at 15, 16, …, 35 °C.
pub const WATER_VISCOSITY: [f64; 21] = [
    0.01138, 0.01109, 0.01081, 0.01053, 0.01027, 0.01009, 0.00984, 0.00961, 0.00938, 0.00916,
    0.00895, 0.00875, 0.00855, 0.00836, 0.00818, 0.00800, 0.00784, 0.00768, 0.00752, 0.00737,
    0.00719,
];

/// The calculations of this module by their Python qualified names.
pub fn registry() -> Vec<(&'static str, CalcFn)> {
    vec![
        ("calc_lab.moisture", moisture as CalcFn),
        ("calc_lab.specific_gravity", specific_gravity),
        ("calc_lab.grain_size", grain_size),
        ("calc_lab.atterberg", atterberg),
        ("calc_lab.compaction", compaction),
        ("calc_lab.cbr_lab", cbr_lab),
        ("calc_lab.ucs", ucs),
        ("calc_lab.triaxial", triaxial),
        ("calc_lab.triaxial_cu", triaxial_cu),
        ("calc_lab.direct_shear", direct_shear),
        ("calc_lab.consolidation", consolidation),
        ("calc_lab.swelling", swelling),
        ("calc_lab.la_abrasion", la_abrasion),
        ("calc_lab.soundness", soundness),
        ("calc_lab.slake_durability", slake_durability),
    ]
}

// --------------------------------------------------------------------------- small helpers

/// `_r`: rounded to a fixed number of decimals (display only); `None` for missing or non-finite.
pub fn rd(value: Option<f64>, digits: i32) -> Option<f64> {
    let v = value?;
    if !v.is_finite() {
        return None;
    }
    Some(py_round(v, digits))
}

/// `_r(value, digits)` as JSON.
pub fn rv(value: Option<f64>, digits: i32) -> Value {
    opt(rd(value, digits))
}

/// `_r(value, digits)` of a plain float as JSON.
pub fn rf(value: f64, digits: i32) -> Value {
    opt(rd(Some(value), digits))
}

/// A raw float cell of a result table (`table()` turns a non-finite float into null).
pub fn cell(x: f64) -> Value {
    if x.is_finite() {
        Value::from(x)
    } else {
        Value::Null
    }
}

/// An optional raw float cell of a result table.
pub fn cell_opt(x: Option<f64>) -> Value {
    x.map_or(Value::Null, cell)
}

/// `_opt`: the number under `key`, or the default.
pub fn opt_num(data: &Map<String, Value>, key: &str, default: Option<f64>) -> Option<f64> {
    num(data.get(key)).or(default)
}

/// `_need` (positive): a required number greater than zero.
pub fn need_pos(data: &Map<String, Value>, key: &str, label: &str) -> CalcResult<f64> {
    match num(data.get(key)) {
        None => Err(CalcError(format!("{label} is required"))),
        Some(v) if v <= 0.0 => Err(CalcError(format!("{label} must be greater than zero"))),
        Some(v) => Ok(v),
    }
}

/// `_choice`: `str(data.get(key) or default)`.
pub fn choice(data: &Map<String, Value>, key: &str, default: &str) -> String {
    match data.get(key) {
        Some(v) if truthy(Some(v)) => py::py_str(v),
        _ => default.to_string(),
    }
}

/// `_rows`: the rows of an item table that are objects.
pub fn rows<'a>(data: &'a Map<String, Value>, key: &str) -> Vec<&'a Row> {
    match data.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

/// `_mean`: mean of the finite values; `None` when there are none.
pub fn mean(values: &[Option<f64>]) -> Option<f64> {
    let good: Vec<f64> = values
        .iter()
        .flatten()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if good.is_empty() {
        None
    } else {
        Some(py_sum(&good) / good.len() as f64)
    }
}

fn table_temperature(tbl: &[f64; 21], t: f64) -> CalcResult<f64> {
    if !(15.0..=35.0).contains(&t) {
        return fail("The temperature must be between 15 and 35 °C");
    }
    let lo = t.floor();
    let hi = (lo + 1.0).min(35.0);
    let at = |x: f64| tbl[(x as usize).saturating_sub(15).min(20)];
    if lo == hi {
        return Ok(at(lo));
    }
    Ok(at(lo) + (at(hi) - at(lo)) * (t - lo))
}

/// Density of water (g/cm³) at `t` °C, 15–35 °C, linear between whole degrees.
pub fn water_density(t: f64) -> CalcResult<f64> {
    table_temperature(&WATER_DENSITY, t)
}

/// Dynamic viscosity of water (poise) at `t` °C, 15–35 °C.
pub fn water_viscosity(t: f64) -> CalcResult<f64> {
    table_temperature(&WATER_VISCOSITY, t)
}

/// w (%) from container + wet soil, container + dry soil and container; `None` if incomplete.
pub fn water_content(
    wet: Option<f64>,
    dry: Option<f64>,
    tare: Option<f64>,
) -> CalcResult<Option<f64>> {
    let (Some(wet), Some(dry)) = (wet, dry) else {
        return Ok(None);
    };
    let tare = py::f_or(tare, 0.0);
    if dry - tare <= 0.0 {
        return fail("The dry soil mass must be greater than the container mass");
    }
    if wet < dry {
        return fail("The wet mass must not be less than the dry mass");
    }
    Ok(Some((wet - dry) / (dry - tare) * 100.0))
}

/// Water content of a row from `m_wet`, `m_dry` and `m_tare` (with a suffix such as `_2`).
pub fn row_w(row: &Row, suffix: &str) -> CalcResult<Option<f64>> {
    water_content(
        num(row.get(&format!("m_wet{suffix}"))),
        num(row.get(&format!("m_dry{suffix}"))),
        num(row.get(&format!("m_tare{suffix}"))),
    )
}

/// Newtons per dial division of the proving ring.
pub fn ring_newton(
    data: &Data,
    default_factor: Option<f64>,
    default_unit: &str,
) -> CalcResult<f64> {
    let Some(factor) = opt_num(data, "ring_factor", default_factor) else {
        return fail("Proving ring factor is required");
    };
    if factor <= 0.0 {
        return fail("Proving ring factor must be greater than zero");
    }
    let unit = choice(data, "ring_unit", default_unit);
    match ring_n(&unit) {
        Some(n) => Ok(factor * n),
        None => fail("Choose the unit of the proving ring factor"),
    }
}

/// A stress in kPa from the worksheet unit (`kpa` or kg/cm²).
pub fn to_kpa(value: f64, unit: &str) -> f64 {
    if unit == "kpa" {
        value
    } else {
        value * KPA_PER_KGCM2
    }
}

/// Consistency of clay by its unconfined strength (kPa).
pub fn consistency(qu_kpa: f64) -> &'static str {
    for (limit, name) in [
        (25.0, "Very soft"),
        (50.0, "Soft"),
        (100.0, "Medium"),
        (200.0, "Stiff"),
        (400.0, "Very stiff"),
    ] {
        if qu_kpa < limit {
            return name;
        }
    }
    "Hard"
}

/// A Mohr circle as a chart series (half circle, 5° steps).
pub fn mohr_series(name: &str, s3: f64, s1: f64) -> Value {
    let centre = (s1 + s3) / 2.0;
    let radius = (s1 - s3) / 2.0;
    let pts: Vec<(f64, f64)> = (0..=36)
        .map(|k| {
            let a = (180 - 5 * k) as f64;
            let r = a.to_radians();
            (centre + radius * r.cos(), radius * r.sin())
        })
        .collect();
    series_xy(name, &pts, "line", false)
}

/// Mohr–Coulomb parameters of a set of failure points (see [`strength_fit`]).
#[derive(Debug, Clone, PartialEq)]
pub struct StrengthFit {
    pub c: f64,
    /// Degrees.
    pub phi: f64,
    pub r2: Option<f64>,
    /// "single", "flat", "origin" or "fit".
    pub case: &'static str,
}

/// Mohr–Coulomb parameters from failure points in p–q space (p = (σ1+σ3)/2, q = (σ1−σ3)/2).
///
/// q = a + p tanα gives φ = asin(tanα), c = a / cos φ. A negative intercept is replaced by an
/// envelope through the origin; a slope that does not rise gives φ = 0 and c = mean q.
pub fn strength_fit(points: &[(f64, f64)]) -> CalcResult<StrengthFit> {
    let ps: Vec<f64> = points.iter().map(|p| p.0).collect();
    let qs: Vec<f64> = points.iter().map(|p| p.1).collect();
    let spread = |ps: &[f64]| match (py::fmax(ps), py::fmin(ps)) {
        (Some(hi), Some(lo)) => hi - lo,
        _ => 0.0,
    };
    if points.len() < 2 || spread(&ps) <= 1e-9 {
        if qs.is_empty() {
            return fail("division by zero");
        }
        let mean_q = py_sum(&qs) / qs.len() as f64;
        return Ok(StrengthFit {
            c: mean_q,
            phi: 0.0,
            r2: None,
            case: "single",
        });
    }
    let (a, b, r2) = crate::calcbase::linear_fit(&ps, &qs)?;
    if b >= 1.0 {
        return fail("The failure points do not give a valid strength envelope");
    }
    if b <= 0.0 {
        return Ok(StrengthFit {
            c: py_sum(&qs) / qs.len() as f64,
            phi: 0.0,
            r2: Some(r2),
            case: "flat",
        });
    }
    if a < 0.0 {
        let pq: Vec<f64> = points.iter().map(|(p, q)| p * q).collect();
        let pp: Vec<f64> = ps.iter().map(|p| p * p).collect();
        let slope = dv(py_sum(&pq), py_sum(&pp))?;
        if slope >= 1.0 {
            return fail("The failure points do not give a valid strength envelope");
        }
        return Ok(StrengthFit {
            c: 0.0,
            phi: py::asin(slope)?.to_degrees(),
            r2: Some(r2),
            case: "origin",
        });
    }
    let phi = py::asin(b)?;
    Ok(StrengthFit {
        c: dv(a, phi.cos())?,
        phi: phi.to_degrees(),
        r2: Some(r2),
        case: "fit",
    })
}

/// Notes on how the strength envelope was found.
pub fn fit_notes(case: &str) -> Vec<String> {
    match case {
        "origin" => vec![
            "The fitted intercept was negative; the envelope is taken through the origin.".into(),
        ],
        "flat" | "single" => vec!["The strength does not increase with confining stress; φ is taken as zero and c as the mean strength.".into()],
        _ => Vec::new(),
    }
}

/// Gaussian elimination with partial pivoting (small systems).
fn solve(matrix: &[Vec<f64>], rhs: &[f64]) -> CalcResult<Vec<f64>> {
    let n = rhs.len();
    let mut a: Vec<Vec<f64>> = matrix
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut r = row.clone();
            r.push(rhs[i]);
            r
        })
        .collect();
    for col in 0..n {
        let column: Vec<f64> = (col..n).map(|r| a[r][col].abs()).collect();
        let piv = col + py::argmax(&column).unwrap_or(0);
        if a[piv][col].abs() < 1e-14 {
            return fail("The points do not allow a curve fit");
        }
        a.swap(col, piv);
        for r in (col + 1)..n {
            let f = a[r][col] / a[col][col];
            let pivot = a[col].clone();
            for (k, v) in a[r].iter_mut().enumerate().skip(col) {
                *v -= f * pivot[k];
            }
        }
    }
    let mut out = vec![0.0; n];
    for r in (0..n).rev() {
        let terms: Vec<f64> = ((r + 1)..n).map(|k| a[r][k] * out[k]).collect();
        out[r] = dv(a[r][n] - py_sum(&terms), a[r][r])?;
    }
    Ok(out)
}

/// A least-squares polynomial (x centred on the mean of the points for conditioning).
#[derive(Debug, Clone)]
pub struct Poly {
    mx: f64,
    coef: Vec<f64>,
}

impl Poly {
    pub fn eval(&self, x: f64) -> CalcResult<f64> {
        let terms = self
            .coef
            .iter()
            .enumerate()
            .map(|(i, c)| Ok(c * pw(x - self.mx, i as f64)?))
            .collect::<CalcResult<Vec<f64>>>()?;
        Ok(py_sum(&terms))
    }
}

/// Least-squares polynomial of the given degree through (xs, ys).
pub fn polyfit(xs: &[f64], ys: &[f64], degree: usize) -> CalcResult<Poly> {
    if xs.is_empty() {
        return fail(ZERO_DIV_INT);
    }
    let mx = py_sum(xs) / xs.len() as f64;
    let us: Vec<f64> = xs.iter().map(|x| x - mx).collect();
    let m = degree + 1;
    let mut ata = Vec::with_capacity(m);
    for i in 0..m {
        let mut row = Vec::with_capacity(m);
        for j in 0..m {
            let powers = us
                .iter()
                .map(|u| pw(*u, (i + j) as f64))
                .collect::<CalcResult<Vec<f64>>>()?;
            row.push(py_sum(&powers));
        }
        ata.push(row);
    }
    let mut aty = Vec::with_capacity(m);
    for i in 0..m {
        let terms = us
            .iter()
            .zip(ys)
            .map(|(u, y)| Ok(y * pw(*u, i as f64)?))
            .collect::<CalcResult<Vec<f64>>>()?;
        aty.push(py_sum(&terms));
    }
    let coef = solve(&ata, &aty)?;
    Ok(Poly { mx, coef })
}

const ZERO_DIV_INT: &str = "division by zero";

/// Shape-preserving piecewise cubic Hermite interpolation (Fritsch–Carlson) through (x, y),
/// x strictly increasing. Unlike a natural spline it does not overshoot between the points.
#[derive(Debug, Clone)]
pub struct Pchip {
    x: Vec<f64>,
    y: Vec<f64>,
    h: Vec<f64>,
    m: Vec<f64>,
}

impl Pchip {
    pub fn new(xs: &[f64], ys: &[f64]) -> CalcResult<Pchip> {
        let n = xs.len();
        let h: Vec<f64> = (0..n.saturating_sub(1))
            .map(|i| xs[i + 1] - xs[i])
            .collect();
        if h.iter().any(|v| *v <= 0.0) {
            return fail("The pressures must increase from one load step to the next");
        }
        if h.is_empty() {
            return fail(NOT_CALCULABLE_INDEX);
        }
        let delta: Vec<f64> = (0..n - 1).map(|i| (ys[i + 1] - ys[i]) / h[i]).collect();
        let mut m = vec![0.0; n];
        m[0] = delta[0];
        m[n - 1] = delta[n - 2];
        for i in 1..n - 1 {
            if delta[i - 1] * delta[i] > 0.0 {
                let w1 = 2.0 * h[i] + h[i - 1];
                let w2 = h[i] + 2.0 * h[i - 1];
                m[i] = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
            }
        }
        Ok(Pchip {
            x: xs.to_vec(),
            y: ys.to_vec(),
            h,
            m,
        })
    }

    /// Value, first and second derivative at x.
    pub fn eval(&self, x: f64) -> CalcResult<(f64, f64, f64)> {
        let mut i = 0;
        while i < self.h.len() - 1 && x > self.x[i + 1] {
            i += 1;
        }
        let h = self.h[i];
        let t = (x - self.x[i]) / h;
        let (y0, y1, m0, m1) = (self.y[i], self.y[i + 1], self.m[i] * h, self.m[i + 1] * h);
        let t2 = pw(t, 2.0)?;
        let t3 = pw(t, 3.0)?;
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * y0
            + (t3 - 2.0 * t2 + t) * m0
            + (-2.0 * t3 + 3.0 * t2) * y1
            + (t3 - t2) * m1;
        let d1 = ((6.0 * t2 - 6.0 * t) * y0
            + (3.0 * t2 - 4.0 * t + 1.0) * m0
            + (6.0 * t - 6.0 * t2) * y1
            + (3.0 * t2 - 2.0 * t) * m1)
            / h;
        let d2 = ((12.0 * t - 6.0) * y0
            + (6.0 * t - 4.0) * m0
            + (6.0 - 12.0 * t) * y1
            + (6.0 * t - 2.0) * m1)
            / pw(h, 2.0)?;
        Ok((y, d1, d2))
    }
}

const NOT_CALCULABLE_INDEX: &str = py::NOT_CALCULABLE;

/// x where y reaches target, interpolating linearly in log10 x (xs > 0).
pub fn log_interp_x(target: f64, xs: &[f64], ys: &[f64]) -> CalcResult<Option<f64>> {
    for i in 1..xs.len() {
        let (y0, y1) = (ys[i - 1], ys[i]);
        if (y0 - target) * (y1 - target) <= 0.0 && y0 != y1 {
            let f = (target - y0) / (y1 - y0);
            let l0 = log10(xs[i - 1])?;
            let l1 = log10(xs[i])?;
            return Ok(Some(pw(10.0, l0 + f * (l1 - l0))?));
        }
    }
    Ok(None)
}

// --------------------------------------------------------------------------- classification (ASTM D2487)

/// PI of the A-line at a liquid limit.
pub fn a_line(ll: f64) -> f64 {
    0.73 * (ll - 20.0)
}

/// Position on the plasticity chart: CL, CH, ML, MH or CL-ML.
pub fn plasticity_symbol(ll: f64, pi: f64) -> &'static str {
    let above = pi >= 4.0 && pi >= a_line(ll);
    if ll >= 50.0 {
        return if above { "CH" } else { "MH" };
    }
    if !above {
        return "ML";
    }
    if pi <= 7.0 {
        "CL-ML"
    } else {
        "CL"
    }
}

/// USCS group symbol (ASTM D2487, organic soils excluded); "" when the data do not decide it.
///
/// fines, sand and gravel in %; pi = 0 (or None with ll None) marks non-plastic fines.
pub fn uscs_symbol(
    fines: f64,
    sand: f64,
    gravel: f64,
    ll: Option<f64>,
    pi: Option<f64>,
    cu: Option<f64>,
    cc: Option<f64>,
) -> String {
    let pi_zero = pi == Some(0.0);
    if fines >= 50.0 {
        return match ll {
            None => {
                if pi_zero {
                    "ML".into()
                } else {
                    String::new()
                }
            }
            Some(ll) => plasticity_symbol(ll, py::f_or(pi, 0.0)).into(),
        };
    }
    let prefix = if gravel > sand { "G" } else { "S" };
    let graded = || -> Option<&'static str> {
        let (cu, cc) = (cu?, cc?);
        let need = if prefix == "G" { 4.0 } else { 6.0 };
        Some(if cu >= need && (1.0..=3.0).contains(&cc) {
            "W"
        } else {
            "P"
        })
    };
    let fines_kind = || -> Option<&'static str> {
        match ll {
            None => pi_zero.then_some("M"),
            Some(ll) => {
                let sym = plasticity_symbol(ll, py::f_or(pi, 0.0));
                Some(if sym == "CL-ML" {
                    "CM"
                } else if sym == "CL" || sym == "CH" {
                    "C"
                } else {
                    "M"
                })
            }
        }
    };
    if fines < 5.0 {
        return match graded() {
            Some(g) => format!("{prefix}{g}"),
            None => String::new(),
        };
    }
    let kind = fines_kind();
    if fines > 12.0 {
        return match kind {
            None => String::new(),
            Some("CM") => format!("{prefix}C-{prefix}M"),
            Some(k) => format!("{prefix}{k}"),
        };
    }
    match (graded(), kind) {
        (Some(g), Some(k)) => {
            let f = if k == "C" || k == "CM" { "C" } else { "M" };
            format!("{prefix}{g}-{prefix}{f}")
        }
        _ => String::new(),
    }
}

// --------------------------------------------------------------------------- result bounds

/// `sheets_lab._bounded`: keep only the calculated lab values the result fields of the test
/// accept, so the record can be saved again. `fields` is the list of result field definitions
/// (`{"name", "type", "min"?, "max"?, "options"?}`, options as `[value, label]` pairs or plain
/// values); values outside a number field's range, select values not among its options and keys
/// that are not fields are dropped.
pub fn bound_lab(out: &mut Value, fields: &[Value]) {
    let Some(Value::Object(lab)) = out.get("lab") else {
        return;
    };
    let mut kept = Map::new();
    for (name, value) in lab {
        let Some(f) = fields
            .iter()
            .find(|f| f.get("name").and_then(Value::as_str) == Some(name.as_str()))
        else {
            continue;
        };
        let kind = f.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "number" {
            if let Value::Number(n) = value {
                let v = n.as_f64().unwrap_or(f64::NAN);
                let below = f.get("min").and_then(Value::as_f64).is_some_and(|m| v < m);
                let above = f.get("max").and_then(Value::as_f64).is_some_and(|m| v > m);
                if below || above {
                    continue;
                }
            }
        }
        if kind == "select" {
            let options: Vec<&Value> = f
                .get("options")
                .and_then(Value::as_array)
                .map(|o| {
                    o.iter()
                        .map(|opt| match opt {
                            Value::Array(pair) => pair.first().unwrap_or(&Value::Null),
                            other => other,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !options.iter().any(|o| py_eq(o, value)) {
                continue;
            }
        }
        kept.insert(name.clone(), value.clone());
    }
    if let Value::Object(map) = out {
        map.insert("lab".into(), Value::Object(kept));
    }
}

/// Python `==` between JSON values (numbers compare by value).
fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}
