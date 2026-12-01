//! Seismic site class and design response spectrum after SNI 1726:2019 (tables equal to
//! ASCE 7-16), from the SPT N, undrained strength or shear wave velocity of the top 30 m
//! (port of `backend/app/seismic.py`).

use std::cmp::Ordering;

use serde_json::Value;

use crate::calc::py;
use crate::calcbase::{
    axis, chart, item, opt, py_round, rnd, s, series_xy, table, Calc, CalcError, CalcResult, Data,
};

// Amplification factors; columns are the spectral values the factor is given for.
const FA_COLS: [f64; 6] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5];
const FV_COLS: [f64; 6] = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6];
const FPGA_COLS: [f64; 6] = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6];

fn fa_row(site: &str) -> Option<[f64; 6]> {
    Some(match site {
        "SA" => [0.8; 6],
        "SB" => [0.9; 6],
        "SC" => [1.3, 1.3, 1.2, 1.2, 1.2, 1.2],
        "SD" => [1.6, 1.4, 1.2, 1.1, 1.0, 1.0],
        "SE" => [2.4, 1.7, 1.3, 1.1, 0.9, 0.8],
        _ => return None,
    })
}

fn fv_row(site: &str) -> Option<[f64; 6]> {
    Some(match site {
        "SA" => [0.8; 6],
        "SB" => [0.8; 6],
        "SC" => [1.5, 1.5, 1.5, 1.5, 1.5, 1.4],
        "SD" => [2.4, 2.2, 2.0, 1.9, 1.8, 1.7],
        "SE" => [4.2, 3.3, 2.8, 2.4, 2.2, 2.0],
        _ => return None,
    })
}

fn fpga_row(site: &str) -> Option<[f64; 6]> {
    Some(match site {
        "SA" => [0.8; 6],
        "SB" => [0.9; 6],
        "SC" => [1.3, 1.2, 1.2, 1.2, 1.2, 1.2],
        "SD" => [1.6, 1.4, 1.3, 1.2, 1.1, 1.1],
        "SE" => [2.4, 1.9, 1.6, 1.4, 1.2, 1.1],
        _ => return None,
    })
}

/// Site class code and name, in the order of the Python dict.
pub const CLASS_NAMES: [(&str, &str); 6] = [
    ("SA", "Hard rock"),
    ("SB", "Rock"),
    ("SC", "Very dense soil and soft rock"),
    ("SD", "Medium soil"),
    ("SE", "Soft soil"),
    ("SF", "Special soil (site-specific analysis required)"),
];

/// The name of a site class (`CLASS_NAMES[site]`).
pub fn class_name(site: &str) -> Option<&'static str> {
    CLASS_NAMES
        .iter()
        .find(|(k, _)| *k == site)
        .map(|(_, v)| *v)
}

fn factor(row: Option<[f64; 6]>, cols: &[f64; 6], value: f64) -> Option<f64> {
    let row = row?;
    if value <= cols[0] {
        return Some(row[0]);
    }
    if value >= cols[5] {
        return Some(row[5]);
    }
    for i in 1..cols.len() {
        if value <= cols[i] {
            let f = (value - cols[i - 1]) / (cols[i] - cols[i - 1]);
            return Some(row[i - 1] + f * (row[i] - row[i - 1]));
        }
    }
    Some(row[5])
}

fn cmp_triple(a: &(f64, f64, f64), b: &(f64, f64, f64)) -> Ordering {
    py::cmp_pair(&(a.0, a.1), &(b.0, b.1)).then_with(|| {
        if a.0 == b.0 && a.1 == b.1 {
            py::cmp_f64(a.2, b.2)
        } else {
            Ordering::Equal
        }
    })
}

/// Harmonic average Σd / Σ(d/x) over the top 30 m of `(top, base, value)` layers. The deepest
/// value is extended to 30 m when the data stop short. Returns `(average, depth covered)`.
pub fn average_over_30m(layers: &[(f64, f64, f64)]) -> (Option<f64>, f64) {
    let mut usable: Vec<(f64, f64, f64)> = layers
        .iter()
        .copied()
        .filter(|(t, b, v)| b > t && *v > 0.0)
        .collect();
    usable.sort_by(cmp_triple);
    let Some(last) = usable.last().copied() else {
        return (None, 0.0);
    };
    let mut total_d = 0.0;
    let mut total_r = 0.0;
    let mut covered = 0.0;
    for &(top, base, value) in &usable {
        if top >= 30.0 {
            break;
        }
        let b = py::min2(base, 30.0);
        let d = b - py::max2(top, covered);
        if d <= 0.0 {
            continue;
        }
        total_d += d;
        total_r += d / value;
        covered = b;
    }
    if covered < 30.0 {
        let d = 30.0 - covered;
        total_d += d;
        total_r += d / last.2;
    }
    let deepest = py::max_of(&usable.iter().map(|x| x.1).collect::<Vec<_>>()).unwrap_or(0.0);
    let avg = if total_r != 0.0 {
        Some(total_d / total_r)
    } else {
        None
    };
    (avg, py::min2(deepest, 30.0))
}

/// SPT tests `(depth, N)` as layers: each N stands for the depth half-way to its neighbours.
pub fn spt_layers(spt: &[(f64, f64)]) -> Vec<(f64, f64, f64)> {
    let mut tests: Vec<(f64, f64)> = spt.iter().map(|&(d, n)| (d, py::max2(n, 1.0))).collect();
    tests.sort_by(py::cmp_pair);
    let mut out = Vec::with_capacity(tests.len());
    for (i, &(d, n)) in tests.iter().enumerate() {
        let top = if i == 0 {
            0.0
        } else {
            (tests[i - 1].0 + d) / 2.0
        };
        let base = if i + 1 == tests.len() {
            py::max2(d, top + 0.1)
        } else {
            (d + tests[i + 1].0) / 2.0
        };
        out.push((top, base, py::min2(n, 100.0)));
    }
    out
}

/// Site class from the average shear wave velocity, SPT N or undrained strength (the first
/// one given is used).
pub fn classify(vs: Option<f64>, n: Option<f64>, su: Option<f64>) -> CalcResult<&'static str> {
    if let Some(vs) = vs {
        return Ok(if vs > 1500.0 {
            "SA"
        } else if vs > 750.0 {
            "SB"
        } else if vs > 350.0 {
            "SC"
        } else if vs >= 175.0 {
            "SD"
        } else {
            "SE"
        });
    }
    if let Some(n) = n {
        return Ok(if n > 50.0 {
            "SC"
        } else if n >= 15.0 {
            "SD"
        } else {
            "SE"
        });
    }
    if let Some(su) = su {
        return Ok(if su >= 100.0 {
            "SC"
        } else if su >= 50.0 {
            "SD"
        } else {
            "SE"
        });
    }
    Err(CalcError::new(
        "Enter SPT, undrained strength or shear wave velocity data",
    ))
}

/// Design values and spectrum of a site class.
#[derive(Debug, Clone, PartialEq)]
pub struct Design {
    pub site: String,
    pub fa: f64,
    pub fv: f64,
    pub fpga: f64,
    pub sms: f64,
    pub sm1: f64,
    pub sds: f64,
    pub sd1: f64,
    pub pga_m: f64,
    pub t0: f64,
    pub ts: f64,
    /// `(T rounded to 3 decimals, Sa)`.
    pub curve: Vec<(f64, f64)>,
}

/// Longest spectrum the server draws; Python looped until T reached 3 Ts, which never ends for
/// an infinite Ts.
const MAX_CURVE_POINTS: usize = 100_000;

/// Design spectrum after SNI 1726:2019. `Ok(None)` for a site class without amplification
/// factors (SF); `Err` with Python's text where Python divides by zero.
pub fn design(site: &str, pga: f64, ss: f64, s1: f64, tl: f64) -> CalcResult<Option<Design>> {
    let (Some(fa), Some(fv), Some(fpga)) = (
        factor(fa_row(site), &FA_COLS, ss),
        factor(fv_row(site), &FV_COLS, s1),
        factor(fpga_row(site), &FPGA_COLS, pga),
    ) else {
        return Ok(None);
    };
    let sms = fa * ss;
    let sm1 = fv * s1;
    let sds = 2.0 / 3.0 * sms;
    let sd1 = 2.0 / 3.0 * sm1;
    let t0 = if sds > 0.0 { 0.2 * sd1 / sds } else { 0.0 };
    let ts = if sds > 0.0 { sd1 / sds } else { 0.0 };
    let mut curve = Vec::new();
    let mut t = 0.0f64;
    while t <= py::max2(4.0, ts * 3.0) + 1e-9 && curve.len() < MAX_CURVE_POINTS {
        let sa = if t < t0 {
            if t0 > 0.0 {
                sds * (0.4 + 0.6 * t / t0)
            } else {
                sds
            }
        } else if t <= ts {
            sds
        } else if t <= tl {
            py::div(sd1, t)?
        } else {
            py::div(sd1 * tl, py::pow(t, 2.0)?)?
        };
        curve.push((py_round(t, 3), sa));
        t += if t < 1.0 { 0.02 } else { 0.05 };
    }
    Ok(Some(Design {
        site: site.to_string(),
        fa,
        fv,
        fpga,
        sms,
        sm1,
        sds,
        sd1,
        pga_m: fpga * pga,
        t0,
        ts,
        curve,
    }))
}

fn blank(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
        || matches!(value, Some(Value::String(s)) if s.is_empty())
}

/// Shear wave velocity layers `(top, base, vs)` from the `vs_layers` input rows.
fn vs_layers(inputs: &Data) -> CalcResult<Vec<(f64, f64, f64)>> {
    let value = inputs.get("vs_layers");
    if !py::truthy(value) {
        return Ok(Vec::new());
    }
    let rows: Vec<&Value> = match value {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(Value::String(_)) | Some(Value::Object(_)) => {
            return Err(CalcError::new("'str' object has no attribute 'get'"))
        }
        Some(other) => {
            return Err(CalcError(format!(
                "'{}' object is not iterable",
                py::type_name(other)
            )))
        }
        None => Vec::new(),
    };
    let mut out = Vec::new();
    for r in rows {
        let Value::Object(r) = r else {
            return Err(CalcError(format!(
                "'{}' object has no attribute 'get'",
                py::type_name(r)
            )));
        };
        if blank(r.get("top")) || blank(r.get("base")) || blank(r.get("vs")) {
            continue;
        }
        out.push((
            py::float_at(r, "top")?,
            py::float_at(r, "base")?,
            py::float_at(r, "vs")?,
        ));
    }
    Ok(out)
}

/// The seismic site class analysis: inputs `pga`, `ss`, `s1`, optional `tl`, `site` (forced
/// class) and `vs_layers` rows; `spt` holds the `(depth, N)` of a borehole's SPT, if any.
pub fn site_class_analysis(inputs: &Data, spt: &[(f64, f64)]) -> CalcResult<Value> {
    let f = |key: &str| -> CalcResult<Option<f64>> {
        let v = inputs.get(key);
        if blank(v) {
            return Ok(None);
        }
        match v {
            Some(v) => py::to_float(v)
                .map(Some)
                .map_err(|_| CalcError(format!("{key} must be a number"))),
            None => Ok(None),
        }
    };
    let (pga, ss, s1) = (f("pga")?, f("ss")?, f("s1")?);
    let (Some(pga), Some(ss), Some(s1)) = (pga, ss, s1) else {
        return Err(CalcError::new(
            "Enter PGA, Ss and S1 from the hazard map (site class SB)",
        ));
    };
    let tl = match f("tl")? {
        Some(x) if x != 0.0 => x,
        _ => 20.0,
    };
    let vs_rows = vs_layers(inputs)?;
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut vs_bar = None;
    let mut n_bar = None;
    if !vs_rows.is_empty() {
        let (avg, covered) = average_over_30m(&vs_rows);
        vs_bar = avg;
        rows.push(vec![
            s("Vs30"),
            opt(rnd(avg, 4)),
            s("m/s"),
            opt(rnd(Some(covered), 3)),
        ]);
    }
    if !spt.is_empty() {
        let (avg, covered) = average_over_30m(&spt_layers(spt));
        n_bar = avg;
        rows.push(vec![
            s("N̄ (SPT)"),
            opt(rnd(avg, 3)),
            s(""),
            opt(rnd(Some(covered), 3)),
        ]);
    }
    let forced = inputs
        .get("site")
        .filter(|v| py::truthy(Some(v)))
        .map(|v| py::py_str(v).to_uppercase())
        .unwrap_or_default();
    let site: &'static str = match CLASS_NAMES.iter().find(|(k, _)| *k == forced) {
        Some((k, _)) => k,
        None => classify(vs_bar, n_bar, None)?,
    };
    if site == "SF" {
        return Err(CalcError::new(
            "Site class SF needs a site-specific response analysis",
        ));
    }
    let d = design(site, pga, ss, s1, tl)?.ok_or_else(|| {
        CalcError::new("Enter SPT, undrained strength or shear wave velocity data")
    })?;
    let r3 = |x: f64| opt(rnd(Some(x), 3));
    let values = vec![
        item(
            "Site class",
            s(format!("{site} – {}", class_name(site).unwrap_or(""))),
            "",
        ),
        item("Fa", r3(d.fa), ""),
        item("Fv", r3(d.fv), ""),
        item("FPGA", r3(d.fpga), ""),
        item("SMS", r3(d.sms), "g"),
        item("SM1", r3(d.sm1), "g"),
        item("SDS", r3(d.sds), "g"),
        item("SD1", r3(d.sd1), "g"),
        item("PGA_M (amax)", r3(d.pga_m), "g"),
        item("T0", r3(d.t0), "s"),
        item("Ts", r3(d.ts), "s"),
    ];
    let notes = [
        "Averages over the top 30 m: Σd / Σ(d/x); the deepest value is extended to 30 m when the data stop short.",
        "Fa, Fv and FPGA after SNI 1726:2019 with linear interpolation; PGA, Ss and S1 are bedrock (SB) values from the hazard map.",
        "Site class SF (liquefiable, sensitive or very soft thick clay) needs a site-specific analysis; check it separately.",
        "Use PGA_M as amax in the liquefaction analysis.",
        "Preliminary estimate only; results must be checked by a qualified geotechnical engineer.",
    ];
    let tables = if rows.is_empty() {
        Vec::new()
    } else {
        vec![table(
            "Averages over 30 m",
            &["Parameter", "Value", "Unit", "Data to depth (m)"],
            rows,
            None,
            None,
        )]
    };
    Ok(Calc {
        summary: vec![
            item("Site class", s(site), ""),
            item("SDS", r3(d.sds), "g"),
            item("SD1", r3(d.sd1), "g"),
            item("PGA_M", r3(d.pga_m), "g"),
        ],
        values,
        tables,
        charts: vec![chart(
            "Design response spectrum",
            axis("Period T (s)", false, false),
            axis("Sa (g)", false, false),
            vec![series_xy("Sa", &d.curve, "line", false)],
        )],
        notes: notes.iter().map(|n| n.to_string()).collect(),
        method: "SNI 1726:2019 site classification and design spectrum".into(),
        lab: None,
    }
    .to_value())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(v: Value) -> Data {
        v.as_object().cloned().unwrap_or_default()
    }

    // Port of tests/test_tools.py::test_site_class_and_spectrum
    #[test]
    fn site_class_and_spectrum() {
        assert_eq!(classify(None, Some(10.0), None).unwrap(), "SE");
        assert_eq!(classify(None, Some(30.0), None).unwrap(), "SD");
        assert_eq!(classify(Some(400.0), None, None).unwrap(), "SC");
        let d = design("SD", 0.4, 0.8, 0.4, 20.0).unwrap().unwrap();
        assert!(
            (d.fa - 1.18).abs() < 1e-9 && (d.fv - 1.9).abs() < 1e-9 && (d.fpga - 1.2).abs() < 1e-9
        );
        assert!((d.sds - 2.0 / 3.0 * 1.18 * 0.8).abs() < 1e-9);
        let (avg, _) = average_over_30m(&[(0.0, 10.0, 100.0), (10.0, 30.0, 300.0)]);
        assert!((avg.unwrap() - 30.0 / (10.0 / 100.0 + 20.0 / 300.0)).abs() < 1e-9);
        let out = site_class_analysis(
            &data(json!({"pga": 0.3, "ss": 0.7, "s1": 0.3})),
            &[(1.5, 4.0), (3.0, 6.0), (6.0, 8.0)],
        )
        .unwrap();
        assert!(out["summary"]
            .as_str()
            .unwrap()
            .starts_with("Site class = SE"));
        assert!(site_class_analysis(&data(json!({"pga": 0.3})), &[]).is_err());
    }

    #[test]
    fn site_class_input_errors() {
        let err =
            site_class_analysis(&data(json!({"pga": "x", "ss": 1, "s1": 1})), &[]).unwrap_err();
        assert_eq!(err.0, "pga must be a number");
        let err = site_class_analysis(
            &data(json!({"pga": 0.3, "ss": 0.7, "s1": 0.3, "site": "sf"})),
            &[],
        )
        .unwrap_err();
        assert_eq!(
            err.0,
            "Site class SF needs a site-specific response analysis"
        );
        let out = site_class_analysis(
            &data(json!({"pga": 0.4, "ss": 0.9, "s1": 0.4, "vs_layers": [{"top": 0, "base": 30, "vs": 250}]})),
            &[],
        )
        .unwrap();
        assert!(out["summary"].as_str().unwrap().contains("SD"));
    }
}
