//! 04 Geophysics: resistivity sounding and imaging, downhole and crosshole seismic, thermal
//! needle probe.

use std::f64::consts::PI;

use serde_json::{json, Value};

use super::{c, co, mean, n, pts, r, rd, rows, strings, txt, Row, G};
use crate::calc::py;
use crate::calcbase::{
    axis, chart, int, item, linear_fit, num, py_round, py_sum, rnd, s, series, table, thin, Calc,
    CalcError, CalcResult, Data, Item,
};
use crate::seismic;

/// `a or b` for optional floats.
fn or_opt(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match a {
        Some(x) if x != 0.0 => Some(x),
        _ => b,
    }
}

/// Min and max of the rounded apparent resistivities (`None` if one of them is missing,
/// which made Python fail; here the calculation reports bad data instead).
fn rho_range(values: &[Option<f64>]) -> CalcResult<(Option<f64>, Option<f64>)> {
    if values.len() > 1 && values.iter().any(Option::is_none) {
        return Err(CalcError::new("The data cannot be calculated"));
    }
    let xs: Vec<f64> = values.iter().flatten().copied().collect();
    Ok((py::min_of(&xs), py::max_of(&xs)))
}

// --------------------------------------------------------------------------- resistivity

/// 04.01 vertical electrical sounding: K, apparent resistivity, repeat error, sounding curve.
pub fn resistivity_1d(data: &Data) -> CalcResult<Value> {
    let array = {
        let t = py::txt(data.get("array"));
        if t.is_empty() {
            "schlumberger".to_string()
        } else {
            t
        }
    };
    let wenner = array == "wenner";
    let limit = py::or(num(data.get("repeat_limit")), 10.0);
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut means: Vec<Option<f64>> = Vec::new();
    let mut curve: Vec<(f64, f64)> = Vec::new();
    let mut flagged = 0i64;
    let mut short_mn = 0;
    for row in rows(data, "readings")? {
        let (mut ab2, mut mn2, mut a) = (n(row, "ab2"), n(row, "mn2"), n(row, "a"));
        let k;
        if wenner {
            a = a.or(ab2.map(|x| 2.0 * x / 3.0));
            let Some(av) = a.filter(|v| *v > 0.0) else {
                continue;
            };
            k = 2.0 * PI * av;
            ab2 = Some(1.5 * av);
            mn2 = Some(0.5 * av);
        } else {
            let (Some(ab), Some(mn)) = (ab2, mn2) else {
                continue;
            };
            if mn <= 0.0 || ab <= mn {
                return Err(CalcError::new(
                    "AB/2 must be larger than MN/2 and MN/2 greater than zero",
                ));
            }
            k = PI * (py::pow(ab, 2.0)? - py::pow(mn, 2.0)?) / (2.0 * mn);
            if ab < 5.0 * mn {
                short_mn += 1;
            }
        }
        let mut rhos = Vec::new();
        for (vk, ik) in [("v1", "i1"), ("v2", "i2")] {
            if let (Some(v), Some(i)) = (n(row, vk), n(row, ik).filter(|i| *i != 0.0)) {
                rhos.push(k * v / i);
            }
        }
        if rhos.is_empty() {
            continue;
        }
        let avg = py_sum(&rhos) / rhos.len() as f64;
        let err = if rhos.len() == 2 && avg != 0.0 {
            Some((rhos[0] - rhos[1]).abs() / avg * 100.0)
        } else {
            None
        };
        let repeat = err.is_some_and(|e| e > limit);
        if repeat {
            flagged += 1;
        }
        let avg_r = rnd(Some(avg), 4);
        out_rows.push(vec![
            co(ab2),
            co(mn2),
            if wenner { co(a) } else { Value::Null },
            c(py_round(k, 3)),
            r(Some(rhos[0]), 4),
            if rhos.len() > 1 {
                r(Some(rhos[1]), 4)
            } else {
                Value::Null
            },
            co(avg_r),
            r(err, 3),
            s(if repeat { "Repeat" } else { "" }),
        ]);
        means.push(avg_r);
        if avg > 0.0 {
            if let Some(x) = ab2 {
                curve.push((x, avg));
            }
        }
    }
    if out_rows.is_empty() {
        return Err(CalcError::new(
            "Enter the electrode spacings with voltage and current",
        ));
    }
    let mut notes = strings(&[
        "ρa = K × V / I with V in mV and I in mA; Wenner K = 2πa, Schlumberger K = π((AB/2)² − (MN/2)²) / MN.",
        "Readings whose two measurements differ by more than the repeat limit should be measured again.",
    ]);
    if short_mn > 0 {
        notes.push("Some Schlumberger readings have AB smaller than five times MN.".into());
    }
    let (lo, hi) = rho_range(&means)?;
    curve.sort_by(py::cmp_pair);
    let count = int(out_rows.len() as i64);
    Ok(Calc {
        summary: vec![
            item("Readings", count.clone(), ""),
            item("ρa minimum", r(lo, 4), "Ω·m"),
            item("ρa maximum", r(hi, 4), "Ω·m"),
        ],
        values: vec![
            item("Readings", count, ""),
            item("ρa minimum", r(lo, 4), "Ω·m"),
            item("ρa maximum", r(hi, 4), "Ω·m"),
            item("Readings to repeat", int(flagged), ""),
        ],
        tables: vec![table(
            "Apparent resistivity",
            &[
                "AB/2 (m)",
                "MN/2 (m)",
                "a (m)",
                "K (m)",
                "ρa 1 (Ω·m)",
                "ρa 2 (Ω·m)",
                "ρa mean (Ω·m)",
                "Repeat error (%)",
                "Check",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![chart(
            "Sounding curve",
            axis("AB/2 (m)", true, false),
            axis("Apparent resistivity (Ω·m)", true, false),
            vec![series("ρa", &pts(&curve), "both", false)],
        )],
        notes,
        method: "DC resistivity sounding (ASTM D6431)".into(),
        ..Default::default()
    }
    .to_value())
}

/// Median depth of investigation z/a (Edwards 1977, as tabulated by Loke) for n = 1..8.
fn depth_table(array: &str) -> Option<[f64; 8]> {
    match array {
        "dipole_dipole" => Some([0.416, 0.697, 0.962, 1.220, 1.476, 1.730, 1.983, 2.236]),
        "wenner_schlumberger" | "pole_dipole" => {
            Some([0.52, 0.93, 1.32, 1.71, 2.09, 2.48, 2.86, 3.25])
        }
        _ => None,
    }
}

/// Pseudo-depth of level `n` (a whole number, 1 or more) with unit spacing `a` for an
/// electrode array.
pub fn pseudo_depth(array: &str, n: f64, a: f64) -> Option<f64> {
    if array == "wenner" {
        return Some(0.519 * n * a);
    }
    let t = depth_table(array)?;
    if n <= 8.0 {
        let i = (n - 1.0).max(0.0) as usize;
        return Some(t[i.min(7)] * a);
    }
    let step = t[7] - t[6];
    Some((t[7] + step * (n - 8.0)) * a)
}

/// 04.02 resistivity imaging: K, apparent resistivity, datum position and pseudo-depth.
pub fn resistivity_2d(data: &Data) -> CalcResult<Value> {
    let array = {
        let t = py::txt(data.get("array"));
        if t.is_empty() {
            "wenner".to_string()
        } else {
            t
        }
    };
    let a = match num(data.get("spacing")) {
        Some(a) if a != 0.0 && a > 0.0 => a,
        _ => return Err(CalcError::new("Unit electrode spacing a is required")),
    };
    let start = py::or(num(data.get("line_start")), 0.0);
    let mut next_c1: Vec<(f64, f64)> = Vec::new();
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut levels: Vec<f64> = Vec::new();
    let mut rhos: Vec<Option<f64>> = Vec::new();
    let mut points: Vec<Value> = Vec::new();
    for row in rows(data, "readings")? {
        let (Some(n_raw), Some(v), Some(i)) =
            (n(row, "n"), n(row, "v"), n(row, "i").filter(|i| *i != 0.0))
        else {
            continue;
        };
        py::int_of(n_raw)?;
        let nf = n_raw.trunc() + 0.0; // Python int(n), kept as a whole float
        if nf < 1.0 {
            return Err(CalcError::new("The level n must be one or more"));
        }
        let lv = nf;
        let c1 = n(row, "x").unwrap_or_else(|| {
            next_c1
                .iter()
                .find(|(k, _)| *k == lv)
                .map_or(start, |(_, x)| *x)
        });
        match next_c1.iter_mut().find(|(k, _)| *k == lv) {
            Some(entry) => entry.1 = c1 + a,
            None => next_c1.push((lv, c1 + a)),
        }
        let (pos, k): ([Option<f64>; 4], f64) = match array.as_str() {
            "wenner" => {
                let sp = nf * a;
                (
                    [
                        Some(c1),
                        Some(c1 + sp),
                        Some(c1 + 2.0 * sp),
                        Some(c1 + 3.0 * sp),
                    ],
                    2.0 * PI * sp,
                )
            }
            "dipole_dipole" => (
                [
                    Some(c1 + a),
                    Some(c1 + (nf + 1.0) * a),
                    Some(c1 + (nf + 2.0) * a),
                    Some(c1),
                ],
                PI * nf * (nf + 1.0) * (nf + 2.0) * a,
            ),
            "wenner_schlumberger" => (
                [
                    Some(c1),
                    Some(c1 + nf * a),
                    Some(c1 + (nf + 1.0) * a),
                    Some(c1 + (2.0 * nf + 1.0) * a),
                ],
                PI * nf * (nf + 1.0) * a,
            ),
            "pole_dipole" => (
                [Some(c1), Some(c1 + nf * a), Some(c1 + (nf + 1.0) * a), None],
                2.0 * PI * nf * (nf + 1.0) * a,
            ),
            _ => return Err(CalcError::new("Choose the electrode array")),
        };
        let x = if array == "pole_dipole" {
            c1 + (nf + 0.5) * a / 2.0
        } else {
            py_sum(&pos.iter().flatten().copied().collect::<Vec<_>>()) / 4.0
        };
        let z = pseudo_depth(&array, lv, a).unwrap_or(0.0);
        let rho = k * v / i;
        let rho_r = rnd(Some(rho), 4);
        out_rows.push(vec![
            py::int_value(lv),
            co(pos[0]),
            co(pos[1]),
            co(pos[2]),
            co(pos[3]),
            c(py_round(k, 3)),
            c(v),
            c(i),
            co(rho_r),
            c(py_round(x, 3)),
            c(py_round(z, 3)),
        ]);
        levels.push(lv);
        rhos.push(rho_r);
        if rho > 0.0 {
            points.push(json!([rnd(Some(x), 5), rnd(Some(z), 5), rnd(Some(rho), 5)]));
        }
    }
    if out_rows.is_empty() {
        return Err(CalcError::new(
            "Enter the readings with level n, voltage and current",
        ));
    }
    rho_range(&rhos)?;
    let mut sorted: Vec<f64> = rhos.iter().flatten().copied().collect();
    sorted.sort_by(|x, y| py::cmp_f64(*x, *y));
    let m = sorted.len();
    let median = if m == 0 {
        None
    } else if m % 2 == 1 {
        Some(sorted[m / 2])
    } else {
        Some((sorted[m / 2 - 1] + sorted[m / 2]) / 2.0)
    };
    levels.sort_by(|x, y| py::cmp_f64(*x, *y));
    levels.dedup();
    let pseudo = json!({
        "title": "Apparent resistivity pseudo-section",
        "kind": "value",
        "x": axis("Distance along the line (m)", false, false),
        "y": axis("Pseudo-depth (m)", false, true),
        "points": points,
        "value_label": "Apparent resistivity (Ω·m)",
        "log_value": true,
    });
    let count = int(out_rows.len() as i64);
    Ok(Calc {
        summary: vec![item("Data points", count.clone(), ""), item("ρa median", r(median, 4), "Ω·m")],
        values: vec![
            item("Data points", count, ""),
            item("Levels", int(levels.len() as i64), ""),
            item("ρa minimum", r(sorted.first().copied(), 4), "Ω·m"),
            item("ρa median", r(median, 4), "Ω·m"),
            item("ρa maximum", r(sorted.last().copied(), 4), "Ω·m"),
        ],
        tables: vec![table(
            "Apparent resistivity",
            &[
                "n",
                "C1 (m)",
                "P1 (m)",
                "P2 (m)",
                "C2 (m)",
                "K (m)",
                "V (mV)",
                "I (mA)",
                "ρa (Ω·m)",
                "Datum x (m)",
                "Pseudo-depth (m)",
            ],
            thin(&out_rows, 400),
            None,
            None,
        )],
        charts: vec![pseudo],
        notes: strings(&[
            "Wenner K = 2πna, dipole–dipole K = πn(n+1)(n+2)a, Wenner–Schlumberger K = πn(n+1)a, pole–dipole K = 2πn(n+1)a.",
            "Pseudo-depth is the median depth of investigation (Edwards 1977) and is for plotting only; the resistivity model comes from inversion.",
            "When the first electrode position is left empty the readings of each level start at the line start and move by one spacing a.",
        ]),
        method: "DC resistivity imaging (ASTM D6431)".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- seismic

/// Gmax (MPa), Poisson's ratio and E (MPa) from Vp, Vs (m/s) and unit weight (kN/m³).
fn moduli(
    vp: Option<f64>,
    vs: Option<f64>,
    gamma: f64,
) -> CalcResult<(Option<f64>, Option<f64>, Option<f64>)> {
    let rho = gamma / G; // Mg/m³
    let gmax = match vs {
        Some(v) if v != 0.0 => Some(rho * py::pow(v, 2.0)? / 1000.0),
        _ => None,
    };
    let nu = match (vp, vs) {
        (Some(p), Some(v)) if p != 0.0 && v != 0.0 && p > v => {
            let (p2, v2) = (py::pow(p, 2.0)?, py::pow(v, 2.0)?);
            Some(py::div(p2 - 2.0 * v2, 2.0 * (p2 - v2))?)
        }
        _ => None,
    };
    let e = match (gmax, nu) {
        (Some(g), Some(nu)) => Some(2.0 * g * (1.0 + nu)),
        _ => None,
    };
    Ok((gmax, nu, e))
}

fn vs30_values(
    layers: &[(f64, f64, f64)],
) -> (Vec<Item>, Vec<String>, Option<f64>, Option<&'static str>) {
    let (vs30, covered) = seismic::average_over_30m(layers);
    let Some(vs30) = vs30 else {
        return (Vec::new(), Vec::new(), None, None);
    };
    let site = seismic::classify(Some(vs30), None, None).unwrap_or("SE");
    let notes = strings(&["Vs30 = 30 / Σ(d / Vs) over the top 30 m; the deepest velocity is extended to 30 m when the data stop short."]);
    let vs30_r = rnd(Some(vs30), 4);
    (
        vec![
            item("Vs30", crate::calcbase::opt(vs30_r), "m/s"),
            item(
                "Site class (SNI 1726:2019)",
                s(format!(
                    "{site} – {}",
                    seismic::class_name(site).unwrap_or("")
                )),
                "",
            ),
            item("Data to depth", r(Some(covered), 4), "m"),
        ],
        notes,
        vs30_r,
        Some(site),
    )
}

const MODULI_NOTE: &str =
    "Gmax = ρ Vs², ν = (Vp² − 2Vs²) / (2(Vp² − Vs²)), E = 2 Gmax (1 + ν) with ρ = γ / g.";

/// 04.03 downhole seismic: slant distance, interval Vp and Vs, Gmax, ν, E, Vs30.
pub fn downhole(data: &Data) -> CalcResult<Value> {
    let x = match num(data.get("source_offset")) {
        Some(x) if x >= 0.0 => x,
        _ => return Err(CalcError::new("Source offset is required")),
    };
    let dz0 = py::or(num(data.get("source_elevation")), 0.0);
    let gamma_in = num(data.get("unit_weight"));
    let assumed = gamma_in.is_none();
    let gamma_default = gamma_in.unwrap_or(18.0);
    let mut keyed: Vec<(f64, &Row)> = Vec::new();
    for row in rows(data, "readings")? {
        if n(row, "depth").is_some() && (n(row, "tp").is_some() || n(row, "ts").is_some()) {
            keyed.push((py::float_at(row, "depth")?, row));
        }
    }
    keyed.sort_by(|a, b| py::cmp_f64(a.0, b.0));
    if keyed.len() < 2 {
        return Err(CalcError::new(
            "Enter at least two depths with arrival times",
        ));
    }
    // (slant distance, time s) of the previous arrival, P and S
    let mut prev = [(0.0f64, 0.0f64); 2];
    let mut out: Vec<Vec<Value>> = Vec::new();
    let mut layers: Vec<(f64, f64, f64)> = Vec::new();
    let mut vp_pts: Vec<(f64, f64)> = Vec::new();
    let mut vs_pts: Vec<(f64, f64)> = Vec::new();
    let mut last_depth = 0.0;
    let mut bad = 0;
    let mut near = 0;
    for &(depth, row) in &keyed {
        let slant = py::sqrt(py::pow(dz0 + depth, 2.0)? + py::pow(x, 2.0)?)?;
        let mut vel = [None, None];
        let mut direct = [None, None];
        for (j, key) in ["tp", "ts"].iter().enumerate() {
            let Some(t_ms) = n(row, key).filter(|t| *t > 0.0) else {
                continue;
            };
            let t = t_ms / 1000.0;
            direct[j] = Some(slant / t);
            let (l0, t0) = prev[j];
            if t > t0 && slant > l0 {
                vel[j] = Some((slant - l0) / (t - t0));
            } else {
                bad += 1;
            }
            prev[j] = (slant, t);
        }
        let gamma = py::or(n(row, "unit_weight"), gamma_default);
        let (gmax, nu, e) = moduli(vel[0], vel[1], gamma)?;
        let mut flag = "";
        if depth < 3.0 * x {
            flag = "Close to the source";
            near += 1;
        }
        out.push(vec![
            c(py_round(last_depth, 3)),
            c(depth),
            c(py_round(slant, 3)),
            co(n(row, "tp")),
            co(n(row, "ts")),
            r(direct[0], 4),
            r(direct[1], 4),
            r(vel[0], 4),
            r(vel[1], 4),
            c(gamma),
            r(gmax, 4),
            r(nu, 3),
            r(e, 4),
            s(flag),
        ]);
        if let Some(vs) = vel[1].filter(|v| *v != 0.0) {
            layers.push((last_depth, depth, vs));
            vs_pts.extend([(vs, last_depth), (vs, depth)]);
        }
        if let Some(vp) = vel[0].filter(|v| *v != 0.0) {
            vp_pts.extend([(vp, last_depth), (vp, depth)]);
        }
        last_depth = depth;
    }
    let (vs30_vals, vs30_notes, vs30, site) = vs30_values(&layers);
    let mut values = vec![item("Depths", int(out.len() as i64), "")];
    values.extend(vs30_vals);
    let mut notes = strings(&[
        "Slant distance = √((source elevation + depth)² + offset²); interval velocity = Δ slant distance / Δ arrival time between successive depths.",
        MODULI_NOTE,
        "Straight ray paths are assumed (no refraction correction).",
    ]);
    notes.extend(vs30_notes);
    if near > 0 {
        notes.push(
            "Results at depths within three source offsets are questionable (ASTM D7400).".into(),
        );
    }
    if bad > 0 {
        notes.push(
            "Some arrival times do not increase with depth; those intervals have no velocity."
                .into(),
        );
    }
    if assumed {
        notes.push("A unit weight of eighteen kN/m³ is assumed where none is entered.".into());
    }
    Ok(Calc {
        summary: vec![
            item("Vs30", crate::calcbase::opt(vs30), "m/s"),
            item("Site class", site.map_or(Value::Null, s), ""),
        ],
        values,
        tables: vec![table(
            "Downhole velocities",
            &[
                "From (m)",
                "To (m)",
                "Slant distance (m)",
                "tP (ms)",
                "tS (ms)",
                "Vp apparent (m/s)",
                "Vs apparent (m/s)",
                "Vp interval (m/s)",
                "Vs interval (m/s)",
                "γ (kN/m³)",
                "Gmax (MPa)",
                "ν",
                "E (MPa)",
                "Check",
            ],
            out,
            None,
            None,
        )],
        charts: vec![chart(
            "Interval velocity",
            axis("Velocity (m/s)", false, false),
            axis("Depth (m)", false, true),
            vec![
                series("Vp", &pts(&vp_pts), "line", false),
                series("Vs", &pts(&vs_pts), "line", false),
            ],
        )],
        notes,
        method: "Downhole seismic test, interval method (ASTM D7400)".into(),
        ..Default::default()
    }
    .to_value())
}

/// 04.04 crosshole seismic: direct and interval velocities, Gmax, ν, E, Vs30.
pub fn crosshole(data: &Data) -> CalcResult<Value> {
    let (l1_default, l2_default) = (num(data.get("spacing_r1")), num(data.get("spacing_r2")));
    let gamma_in = num(data.get("unit_weight"));
    let assumed = gamma_in.is_none();
    let gamma_default = gamma_in.unwrap_or(18.0);
    let mut keyed: Vec<(f64, &Row)> = Vec::new();
    for row in rows(data, "readings")? {
        if n(row, "depth").is_some() {
            keyed.push((py::float_at(row, "depth")?, row));
        }
    }
    keyed.sort_by(|a, b| py::cmp_f64(a.0, b.0));
    let mut out: Vec<Vec<Value>> = Vec::new();
    let mut vp_pts: Vec<(f64, f64)> = Vec::new();
    let mut vs_pts: Vec<(f64, f64)> = Vec::new();
    let mut prof: Vec<(f64, f64)> = Vec::new();
    for &(depth, row) in &keyed {
        let l1 = or_opt(n(row, "l1"), l1_default);
        let l2 = or_opt(n(row, "l2"), l2_default);
        let direct = |dist: Option<f64>, key: &str| -> Option<f64> {
            let t = n(row, key)?;
            let d = dist.filter(|d| *d != 0.0)?;
            (t != 0.0 && t > 0.0).then(|| d / (t / 1000.0))
        };
        let (vp1, vs1) = (direct(l1, "tp1"), direct(l1, "ts1"));
        let (vp2, vs2) = (direct(l2, "tp2"), direct(l2, "ts2"));
        let interval = |k1: &str, k2: &str| -> Option<f64> {
            let (a, b) = (l1.filter(|x| *x != 0.0)?, l2.filter(|x| *x != 0.0)?);
            let (t1, t2) = (n(row, k1)?, n(row, k2)?);
            (t2 > t1 && b > a).then(|| (b - a) / ((t2 - t1) / 1000.0))
        };
        let (vpi, vsi) = (interval("tp1", "tp2"), interval("ts1", "ts2"));
        let vp = or_opt(vpi, vp1);
        let vs = or_opt(vsi, vs1);
        if vp.is_none() && vs.is_none() {
            continue;
        }
        let gamma = py::or(n(row, "unit_weight"), gamma_default);
        let (gmax, nu, e) = moduli(vp, vs, gamma)?;
        out.push(vec![
            c(depth),
            co(l1),
            r(vp1, 4),
            r(vs1, 4),
            co(l2),
            r(vp2, 4),
            r(vs2, 4),
            r(vpi, 4),
            r(vsi, 4),
            c(gamma),
            r(gmax, 4),
            r(nu, 3),
            r(e, 4),
        ]);
        if let Some(v) = vp.filter(|v| *v != 0.0) {
            vp_pts.push((v, depth));
        }
        if let Some(v) = vs.filter(|v| *v != 0.0) {
            vs_pts.push((v, depth));
            prof.push((depth, v));
        }
    }
    if out.is_empty() {
        return Err(CalcError::new(
            "Enter the depths with source–receiver distances and arrival times",
        ));
    }
    let mut layers = Vec::new();
    for (i, &(d, vs)) in prof.iter().enumerate() {
        let top = if i == 0 {
            0.0
        } else {
            (prof[i - 1].0 + d) / 2.0
        };
        let base = if i + 1 == prof.len() {
            d
        } else {
            (d + prof[i + 1].0) / 2.0
        };
        if base > top {
            layers.push((top, base, vs));
        }
    }
    let (vs30_vals, vs30_notes, vs30, _) = vs30_values(&layers);
    let mut notes = strings(&[
        "Direct velocity = source–receiver distance / travel time; interval velocity = (l2 − l1) / (t2 − t1) between the two receivers and is used when available.",
        MODULI_NOTE,
        "Use distances corrected with the borehole deviation survey.",
    ]);
    notes.extend(vs30_notes);
    if assumed {
        notes.push("A unit weight of eighteen kN/m³ is assumed where none is entered.".into());
    }
    let count = int(out.len() as i64);
    let mut values = vec![item("Depths", count.clone(), "")];
    values.extend(vs30_vals);
    Ok(Calc {
        summary: vec![
            item("Depths", count, ""),
            item("Vs30", crate::calcbase::opt(vs30), "m/s"),
        ],
        values,
        tables: vec![table(
            "Crosshole velocities",
            &[
                "Depth (m)",
                "l1 (m)",
                "Vp direct R1 (m/s)",
                "Vs direct R1 (m/s)",
                "l2 (m)",
                "Vp direct R2 (m/s)",
                "Vs direct R2 (m/s)",
                "Vp interval (m/s)",
                "Vs interval (m/s)",
                "γ (kN/m³)",
                "Gmax (MPa)",
                "ν",
                "E (MPa)",
            ],
            out,
            None,
            None,
        )],
        charts: vec![chart(
            "Crosshole velocity",
            axis("Velocity (m/s)", false, false),
            axis("Depth (m)", false, true),
            vec![
                series("Vp", &pts(&vp_pts), "both", false),
                series("Vs", &pts(&vs_pts), "both", false),
            ],
        )],
        notes,
        method: "Crosshole seismic test (ASTM D4428/D4428M)".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- thermal

/// 04.05 thermal needle probe: λ = Q / (4π S) from the slope of T against ln t; R = 1/λ.
pub fn thermal_resistivity(data: &Data) -> CalcResult<Value> {
    let q = match num(data.get("heat_input")) {
        Some(q) => q,
        None => {
            let (i, e, length) = (
                num(data.get("current")),
                num(data.get("voltage")),
                num(data.get("probe_length")),
            );
            let nz = |x: Option<f64>| x.filter(|v| *v != 0.0);
            let (Some(i), Some(e), Some(length)) = (nz(i), nz(e), nz(length)) else {
                return Err(CalcError::new(
                    "Enter the heater current, voltage and probe length, or the heat input",
                ));
            };
            py::div(e * i, length / 1000.0)?
        }
    };
    if q <= 0.0 {
        return Err(CalcError::new("The heat input must be greater than zero"));
    }
    let readings: Vec<(Option<f64>, Option<f64>, String)> = rows(data, "readings")?
        .into_iter()
        .map(|row| {
            let phase = txt(row, "phase");
            (
                n(row, "time"),
                n(row, "temperature"),
                if phase.is_empty() {
                    "heating".to_string()
                } else {
                    phase
                },
            )
        })
        .collect();
    let mut heat: Vec<(f64, f64)> = readings
        .iter()
        .filter_map(|(t, tt, ph)| match (t, tt) {
            (Some(t), Some(tt)) if ph == "heating" && *t > 0.0 => Some((*t, *tt)),
            _ => None,
        })
        .collect();
    heat.sort_by(py::cmp_pair);
    let mut cool: Vec<(f64, f64)> = readings
        .iter()
        .filter_map(|(t, tt, ph)| match (t, tt) {
            (Some(t), Some(tt)) if ph == "cooling" => Some((*t, *tt)),
            _ => None,
        })
        .collect();
    cool.sort_by(py::cmp_pair);
    if heat.len() < 3 {
        return Err(CalcError::new("Enter at least three heating readings"));
    }
    let t1 = py::or(num(data.get("heating_time")), heat[heat.len() - 1].0);
    let lo = num(data.get("fit_start")).unwrap_or(t1 / 3.0);
    let hi = num(data.get("fit_end")).unwrap_or(t1);
    let mut fit_h: Vec<(f64, f64)> = Vec::new();
    for &(t, tt) in &heat {
        if lo <= t && t <= hi {
            fit_h.push((py::ln(t)?, tt));
        }
    }
    if fit_h.len() < 3 {
        return Err(CalcError::new(
            "At least three heating readings must lie in the fitting window",
        ));
    }
    let (_, s_h, r2_h) = linear_fit(
        &fit_h.iter().map(|p| p.0).collect::<Vec<_>>(),
        &fit_h.iter().map(|p| p.1).collect::<Vec<_>>(),
    )?;
    if s_h <= 0.0 {
        return Err(CalcError::new(
            "The temperature does not rise during heating; check the readings",
        ));
    }
    let lam_h = q / (4.0 * PI * s_h);
    let mut lams = vec![lam_h];
    let mut values: Vec<Item> = vec![
        item("Heat input Q", rd(q, 3), "W/m"),
        item("Heating slope S", rd(s_h, 4), "K"),
        item("λ heating", rd(lam_h, 3), "W/(m·K)"),
        item("Heating fit r²", rd(r2_h, 4), ""),
    ];
    let mut cool_fit: Vec<(f64, f64)> = Vec::new();
    for &(t, tt) in &cool {
        if t - t1 >= t1 / 3.0 {
            cool_fit.push((py::ln(py::div(t, t - t1)?)?, tt));
        }
    }
    if cool_fit.len() >= 3 {
        let (_, s_c, r2_c) = linear_fit(
            &cool_fit.iter().map(|p| p.0).collect::<Vec<_>>(),
            &cool_fit.iter().map(|p| p.1).collect::<Vec<_>>(),
        )?;
        if s_c > 0.0 {
            let lam_c = q / (4.0 * PI * s_c);
            lams.push(lam_c);
            values.extend([
                item("Cooling slope S", rd(s_c, 4), "K"),
                item("λ cooling", rd(lam_c, 3), "W/(m·K)"),
                item("Cooling fit r²", rd(r2_c, 4), ""),
            ]);
        }
    }
    let lam = mean(&lams).unwrap_or(lam_h);
    let rt = py::div(1.0, lam)?;
    values.extend([
        item("Thermal conductivity λ", rd(lam, 3), "W/(m·K)"),
        item("Thermal resistivity R", rd(rt, 4), "m·K/W"),
        item("Thermal resistivity R", rd(rt * 100.0, 2), "°C·cm/W"),
    ]);
    Ok(Calc {
        summary: vec![item("λ", rd(lam, 3), "W/(m·K)"), item("R", rd(rt * 100.0, 2), "°C·cm/W")],
        values,
        charts: vec![chart(
            "Temperature against time",
            axis("Time (s)", true, false),
            axis("Temperature (°C)", false, false),
            vec![series("Heating", &pts(&heat), "both", false), series("Cooling", &pts(&cool), "both", false)],
        )],
        notes: strings(&[
            "λ = Q / (4π S) with Q = E I / L and S the slope of temperature against ln t (heating) or ln(t / (t − t1)) (cooling); R = 1 / λ.",
            "Unless a window is entered, the first third of the heating time is left out of the fit; λ is the mean of heating and cooling when both are available.",
        ]),
        method: "Thermal needle probe (ASTM D5334)".into(),
        ..Default::default()
    }
    .to_value())
}
