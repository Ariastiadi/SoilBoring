//! Compression and shear tests: 05.10 UCS, 05.11 UU triaxial, 05.12 CU triaxial, 05.13 direct shear.

use super::basic::{lab_map, sort_rows_by};
use super::py::{self, dv, fail, fget, pw, sqrt};
use super::*;
use crate::calcbase::{axis, chart, int, item, linear_fit, num, py_sum, s, series_xy, table, Calc};
use std::f64::consts::PI;

fn axial_mm(data: &Data, default: &str) -> f64 {
    if choice(data, "axial_unit", default) == "0.01mm" {
        0.01
    } else {
        1.0
    }
}

/// (strain %, axial stress kPa) with the area corrected for barrelling: A = A0 / (1 − ε).
/// readings: (deformation mm, load dial); a0 cm², h0 mm.
fn stress_strain(
    readings: &[(f64, f64)],
    a0: f64,
    h0: f64,
    newton: f64,
) -> CalcResult<Vec<(f64, f64)>> {
    let mut out = Vec::with_capacity(readings.len());
    for (dl, dial) in readings {
        let eps = dv(*dl, h0)?;
        if eps >= 1.0 {
            return fail("The deformation must be smaller than the specimen height");
        }
        let area = dv(a0, 1.0 - eps)?;
        out.push((eps * 100.0, dv(dial * newton, area)? * 10.0)); // N/cm² → kPa
    }
    Ok(out)
}

/// Peak stress within 15 % strain (the stress at 15 % when there is no peak); (strain %, stress).
fn failure(curve: &[(f64, f64)]) -> (f64, f64) {
    let mut usable: Vec<(f64, f64)> = curve
        .iter()
        .copied()
        .filter(|p| p.0 <= 15.0 + 1e-9)
        .collect();
    if usable.is_empty() {
        usable = curve.iter().take(1).copied().collect();
    }
    let mut best = usable.first().copied().unwrap_or((0.0, 0.0));
    for p in &usable {
        if p.1 > best.1 {
            best = *p;
        }
    }
    best
}

/// 05.10 Unconfined compressive strength (ASTM D2166), strain at failure and sensitivity.
pub fn ucs(data: &Data) -> CalcResult<Value> {
    let d = need_pos(data, "diameter", "Diameter")?;
    let h = need_pos(data, "height", "Height")?;
    let newton = ring_newton(data, Some(0.35), "kgf")?;
    let unit = axial_mm(data, "mm");
    let a0 = PI * pw(d, 2.0)? / 4.0; // cm²
    let readings_in: Vec<&Row> = rows(data, "readings")
        .into_iter()
        .filter(|r| num(r.get("deformation")).is_some())
        .collect();
    let readings = sort_rows_by(readings_in, "deformation", false)?;
    let mut undisturbed: Option<Vec<(f64, f64)>> = None;
    let mut remolded: Option<Vec<(f64, f64)>> = None;
    for key in ["dial_undisturbed", "dial_remolded"] {
        let mut pts = Vec::new();
        for r in &readings {
            if num(r.get(key)).is_some() {
                let x = fget(r, "deformation")? * unit;
                pts.push((x, fget(r, key)?));
            }
        }
        if !pts.is_empty() {
            let curve = stress_strain(&pts, a0, h * 10.0, newton)?;
            if key == "dial_undisturbed" {
                undisturbed = Some(curve);
            } else {
                remolded = Some(curve);
            }
        }
    }
    let Some(und) = undisturbed else {
        return fail("Enter the load dial readings of the undisturbed specimen");
    };
    let (eps_f, qu) = failure(&und);
    if qu <= 0.0 {
        return fail("The load readings give no strength");
    }
    let qr = remolded.as_ref().map(|c| failure(c).1);
    let st = match qr {
        Some(q) if q != 0.0 => Some(qu / q),
        _ => None,
    };
    let w = water_content(
        opt_num(data, "m_wet", None),
        opt_num(data, "m_dry", None),
        opt_num(data, "m_tare", None),
    )?;
    let mass = opt_num(data, "mass", None);
    let vol = a0 * h;
    let rho_m = match mass {
        Some(m) if m != 0.0 => Some(m / vol),
        _ => None,
    };
    let rho_d = match (rho_m, w) {
        (Some(r), Some(w)) => Some(r / (1.0 + w / 100.0)),
        _ => None,
    };
    let mut values = vec![
        item("Unconfined compressive strength qu", rf(qu, 1), "kPa"),
        item("qu", rf(qu / KPA_PER_KGCM2, 3), "kg/cm²"),
        item("Strain at failure", rf(eps_f, 1), "%"),
        item("Undrained shear strength su = qu/2", rf(qu / 2.0, 1), "kPa"),
        item("Consistency", s(consistency(qu)), ""),
    ];
    if py::ftruthy(qr) {
        values.push(item("Remolded strength qu,r", rv(qr, 1), "kPa"));
        values.push(item("Sensitivity St", rv(st, 2), ""));
    }
    if w.is_some() {
        values.push(item("Water content w", rv(w, 2), "%"));
    }
    if rho_m.is_some() {
        values.push(item("Bulk density ρ", rv(rho_m, 3), "g/cm³"));
        values.push(item("Dry density ρd", rv(rho_d, 3), "g/cm³"));
    }
    values.push(item("Initial area A0", rf(a0, 3), "cm²"));
    let rem: &[(f64, f64)] = remolded.as_deref().unwrap_or(&[]);
    // dict(rem).get(e): the last pair with that strain wins.
    let rem_get = |e: f64| rem.iter().rev().find(|p| p.0 == e).map(|p| p.1);
    let mut tbl_rows: Vec<Vec<Value>> = und
        .iter()
        .map(|(e, sv)| vec![rf(*e, 2), rf(*sv, 1), rv(rem_get(*e), 1)])
        .collect();
    tbl_rows.extend(
        rem.iter()
            .filter(|(e, _)| !und.iter().any(|p| p.0 == *e))
            .map(|(e, sv)| vec![rf(*e, 2), Value::Null, rf(*sv, 1)]),
    );
    let tbl = table(
        "Stress–strain",
        &[
            "Strain (%)",
            "Stress, undisturbed (kPa)",
            "Stress, remolded (kPa)",
        ],
        tbl_rows,
        None,
        None,
    );
    let mut sers = vec![
        series_xy("Undisturbed", &und, "line", false),
        series_xy("Peak", &[(eps_f, qu)], "points", false),
    ];
    if let Some(r) = &remolded {
        sers.push(series_xy("Remolded", r, "line", true));
    }
    let charts = vec![
        chart(
            "Stress–strain curve",
            axis("Axial strain (%)", false, false),
            axis("Axial stress (kPa)", false, false),
            sers,
        ),
        chart(
            "Mohr circle",
            axis("Normal stress σ (kPa)", false, false),
            axis("Shear stress τ (kPa)", false, false),
            vec![
                mohr_series("Undisturbed", 0.0, qu),
                series_xy("su", &[(0.0, qu / 2.0), (qu, qu / 2.0)], "line", true),
            ],
        ),
    ];
    Ok(Calc {
        summary: vec![
            item("qu", rf(qu, 1), "kPa"),
            item("ε", rf(eps_f, 1), "%"),
            item("St", rv(st, 2), ""),
        ],
        values,
        tables: vec![tbl],
        charts,
        notes: vec!["Area corrected for barrelling: A = A0 / (1 − ε). Failure is the peak stress, or the stress at 15 % strain.".into()],
        method: "ASTM D2166 / SNI 3638:2012 unconfined compression".into(),
        lab: Some(lab_map(vec![
            ("qu", rf(qu, 1)),
            ("strain", rf(eps_f, 1)),
            ("su", rf(qu / 2.0, 1)),
            ("st", rv(st, 2)),
        ])),
    }
    .to_value())
}

fn specimen_readings(data: &Data, col: &str, unit: f64) -> CalcResult<Vec<(f64, f64)>> {
    let rows_in: Vec<&Row> = rows(data, "readings")
        .into_iter()
        .filter(|r| num(r.get("axial")).is_some())
        .collect();
    let sorted = sort_rows_by(rows_in, "axial", false)?;
    let mut out = Vec::new();
    for r in sorted {
        if num(r.get(col)).is_some() {
            let x = fget(r, "axial")? * unit;
            out.push((x, fget(r, col)?));
        }
    }
    Ok(out)
}

/// Specimen height and diameter (cm) from the row or the sheet.
fn dimensions(data: &Data, spec: &Row) -> CalcResult<(f64, f64)> {
    let d = py::f_or_opt(num(spec.get("diameter")), opt_num(data, "diameter", None));
    let h = py::f_or_opt(num(spec.get("height")), opt_num(data, "height", None));
    match (d, h) {
        (Some(d), Some(h)) if d != 0.0 && h != 0.0 && d > 0.0 && h > 0.0 => Ok((d, h)),
        _ => fail("Specimen height and diameter are required"),
    }
}

fn mohr_chart(
    title: &str,
    circles: &[(f64, f64)],
    c: f64,
    phi: f64,
    label: &str,
) -> CalcResult<Value> {
    let s1s: Vec<f64> = circles.iter().map(|p| p.1).collect();
    let top = py::fmax(&s1s).unwrap_or(1.0);
    let mut sers: Vec<Value> = circles
        .iter()
        .enumerate()
        .map(|(i, (s3, s1))| mohr_series(&format!("Specimen {}", i + 1), *s3, *s1))
        .collect();
    sers.push(series_xy(
        "Failure envelope",
        &[(0.0, c), (top, c + top * py::tan(phi.to_radians())?)],
        "line",
        true,
    ));
    Ok(chart(
        title,
        axis(&format!("Normal stress {label} (kPa)"), false, false),
        axis("Shear stress τ (kPa)", false, false),
        sers,
    ))
}

fn pq_chart(title: &str, pts: &[(f64, f64)], fit: &StrengthFit, xlabel: &str) -> CalcResult<Value> {
    let phi = fit.phi.to_radians();
    let a = fit.c * py::cos(phi)?;
    let ps: Vec<f64> = pts.iter().map(|p| p.0).collect();
    let top = py::fmax(&ps).map_or(1.0, |m| m * 1.2);
    Ok(chart(
        title,
        axis(xlabel, false, false),
        axis("q (kPa)", false, false),
        vec![
            series_xy("Failure points", pts, "points", false),
            series_xy(
                "Kf line",
                &[(0.0, a), (top, a + top * py::sin(phi)?)],
                "line",
                true,
            ),
        ],
    ))
}

struct UuResult {
    n: usize,
    s3: f64,
    dev: f64,
    eps: f64,
    w: Option<f64>,
    rho_m: Option<f64>,
    rho_d: Option<f64>,
}

/// 05.11 Unconsolidated-undrained triaxial test (ASTM D2850).
pub fn triaxial(data: &Data) -> CalcResult<Value> {
    let newton = ring_newton(data, Some(0.35), "kgf")?;
    let unit = axial_mm(data, "0.01mm");
    let sunit = choice(data, "stress_unit", "kgcm2");
    let specs: Vec<&Row> = rows(data, "specimens").into_iter().take(3).collect();
    let mut results: Vec<UuResult> = Vec::new();
    let mut curves = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let readings = specimen_readings(data, &format!("load_{}", i + 1), unit)?;
        let s3_in = num(spec.get("cell_pressure"));
        if readings.is_empty() {
            continue;
        }
        let Some(s3_in) = s3_in else {
            return fail("Cell pressure is required");
        };
        let (d, h) = dimensions(data, spec)?;
        let a0 = PI * pw(d, 2.0)? / 4.0;
        let curve = stress_strain(&readings, a0, h * 10.0, newton)?;
        let (eps_f, dev) = failure(&curve);
        let s3 = to_kpa(s3_in, &sunit);
        let w = water_content(num(spec.get("m_wet")), num(spec.get("m_dry")), Some(0.0))?;
        let vol = a0 * h;
        let m_wet = num(spec.get("m_wet"));
        let rho_m = match m_wet {
            Some(m) if m != 0.0 => Some(dv(m, vol)?),
            _ => None,
        };
        let rho_d = match (rho_m, w) {
            (Some(r), Some(w)) => Some(r / (1.0 + w / 100.0)),
            _ => None,
        };
        results.push(UuResult {
            n: i + 1,
            s3,
            dev,
            eps: eps_f,
            w,
            rho_m,
            rho_d,
        });
        curves.push(series_xy(
            &format!("Specimen {}", i + 1),
            &curve,
            "line",
            false,
        ));
    }
    if results.is_empty() {
        return fail("Enter the readings of at least one specimen");
    }
    let pq: Vec<(f64, f64)> = results
        .iter()
        .map(|r| (r.s3 + r.dev / 2.0, r.dev / 2.0))
        .collect();
    let fit = strength_fit(&pq)?;
    let halves: Vec<f64> = results.iter().map(|r| r.dev / 2.0).collect();
    let su = py_sum(&halves) / results.len() as f64;
    let (c, phi) = (fit.c, fit.phi);
    let values = vec![
        item("Undrained shear strength cu (mean)", rf(su, 1), "kPa"),
        item("Cohesion c", rf(c, 1), "kPa"),
        item("Friction angle φ", rf(phi, 1), "°"),
        item("Coefficient of determination R²", rv(fit.r2, 3), ""),
        item("Consistency", s(consistency(2.0 * su)), ""),
    ];
    let tbl = table(
        "Specimens",
        &[
            "Specimen",
            "σ3 (kPa)",
            "Deviator stress at failure (kPa)",
            "Strain at failure (%)",
            "σ1 (kPa)",
            "su (kPa)",
            "Water content w (%)",
            "Bulk density ρ (g/cm³)",
            "Dry density ρd (g/cm³)",
        ],
        results
            .iter()
            .map(|r| {
                vec![
                    int(r.n as i64),
                    rf(r.s3, 1),
                    rf(r.dev, 1),
                    rf(r.eps, 1),
                    rf(r.s3 + r.dev, 1),
                    rf(r.dev / 2.0, 1),
                    rv(r.w, 2),
                    rv(r.rho_m, 3),
                    rv(r.rho_d, 3),
                ]
            })
            .collect(),
        None,
        None,
    );
    let circles: Vec<(f64, f64)> = results.iter().map(|r| (r.s3, r.s3 + r.dev)).collect();
    let charts = vec![
        chart(
            "Deviator stress versus strain",
            axis("Axial strain (%)", false, false),
            axis("Deviator stress (kPa)", false, false),
            curves,
        ),
        mohr_chart("Mohr circles", &circles, c, phi, "σ")?,
        pq_chart("p–q diagram", &pq, &fit, "p (kPa)")?,
    ];
    let mut notes = vec![
        "c and φ from a least-squares line through the failure points in p–q space: φ = asin(tan α), c = a / cos φ.".to_string(),
        "For saturated clay the undrained strength is cu with φu = 0.".to_string(),
    ];
    notes.extend(fit_notes(fit.case));
    Ok(Calc {
        summary: vec![
            item("cu", rf(su, 1), "kPa"),
            item("c", rf(c, 1), "kPa"),
            item("φ", rf(phi, 1), "°"),
        ],
        values,
        tables: vec![tbl],
        charts,
        notes,
        method: "ASTM D2850 / SNI 4813:2015 unconsolidated-undrained triaxial".into(),
        lab: Some(lab_map(vec![
            ("test", s("UU")),
            ("c", rf(c, 1)),
            ("phi", rf(phi, 1)),
            ("cu", rf(su, 1)),
        ])),
    }
    .to_value())
}

#[derive(Clone, Copy)]
struct CuPoint {
    eps: f64,
    dev: f64,
    u: Option<f64>,
    s3e: f64,
    s1e: f64,
    du: f64,
    ratio: Option<f64>,
}

struct CuResult {
    n: usize,
    cell: f64,
    back: Option<f64>,
    s3t: Option<f64>,
    fail: CuPoint,
    w0: Option<f64>,
    wf: Option<f64>,
    b: Option<f64>,
    a: Option<f64>,
}

/// `max(items, key=...)`: the first item with the greatest key.
fn max_by_key<T: Copy>(items: &[T], key: impl Fn(&T) -> f64) -> Option<T> {
    let keys: Vec<f64> = items.iter().map(&key).collect();
    py::argmax(&keys).map(|i| items[i])
}

/// 05.12 Consolidated-undrained triaxial test with pore pressure measurement (ASTM D4767).
pub fn triaxial_cu(data: &Data) -> CalcResult<Value> {
    let newton = ring_newton(data, None, "kgf")?;
    let unit = axial_mm(data, "0.01mm");
    let sunit = choice(data, "stress_unit", "kgcm2");
    let by_ratio = choice(data, "failure", "max_dev") == "max_ratio";
    let (mem_e, mem_t) = (
        opt_num(data, "membrane_e", None),
        opt_num(data, "membrane_t", None),
    );
    let membrane = py::ftruthy(mem_e) && py::ftruthy(mem_t);
    let specs: Vec<&Row> = rows(data, "specimens").into_iter().take(3).collect();
    let mut results: Vec<CuResult> = Vec::new();
    let (mut dev_curves, mut du_curves, mut ratio_curves, mut paths) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut notes: Vec<String> = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let load = format!("load_{}", i + 1);
        let rows_in: Vec<&Row> = rows(data, "readings")
            .into_iter()
            .filter(|r| num(r.get("axial")).is_some() && num(r.get(&load)).is_some())
            .collect();
        let rows_sorted = sort_rows_by(rows_in, "axial", false)?;
        if rows_sorted.is_empty() {
            continue;
        }
        let (cell, back) = (
            num(spec.get("cell_pressure")),
            num(spec.get("back_pressure")),
        );
        let Some(cell) = cell else {
            return fail("Cell pressure is required");
        };
        let (d, h) = dimensions(data, spec)?;
        let cell_k = to_kpa(cell, &sunit);
        let back_k = back.map(|b| to_kpa(b, &sunit));
        let a0 = PI * pw(d, 2.0)? / 4.0;
        let v0 = PI * pw(d, 2.0)? / 4.0 * h;
        let dvc = py::f_or(num(spec.get("dv_consolidation")), 0.0);
        let ev = dv(dvc, v0)?;
        let lc = h * 10.0 * (1.0 - ev / 3.0); // mm, consolidated length
        let ac = a0 * (1.0 - 2.0 * ev / 3.0); // cm², consolidated area
        let dc = sqrt(4.0 * ac / PI)? * 10.0; // mm
        let mut u0: Option<f64> = None;
        let mut pts: Vec<CuPoint> = Vec::new();
        let u_col = format!("u_{}", i + 1);
        for r in &rows_sorted {
            let eps = dv(fget(r, "axial")? * unit, lc)?;
            if eps >= 1.0 {
                return fail("The deformation must be smaller than the specimen height");
            }
            let area = ac / (1.0 - eps);
            let mut dev = dv(fget(r, &load)? * newton, area)? * 10.0;
            if membrane {
                let (e, t) = (mem_e.unwrap_or(0.0), mem_t.unwrap_or(0.0));
                dev -= dv(4.0 * e * t * eps, dc)?; // membrane correction (kPa)
            }
            let u = num(r.get(&u_col)).map(|v| to_kpa(v, &sunit));
            if u.is_some() && u0.is_none() {
                u0 = u;
            }
            pts.push(CuPoint {
                eps: eps * 100.0,
                dev,
                u,
                s3e: 0.0,
                s1e: 0.0,
                du: 0.0,
                ratio: None,
            });
        }
        let Some(u0) = u0 else {
            return fail("Enter the pore pressure readings");
        };
        for p in pts.iter_mut() {
            let u_k = p.u.unwrap_or(u0);
            p.s3e = cell_k - u_k;
            p.s1e = p.s3e + p.dev;
            p.du = u_k - u0;
            p.ratio = if p.s3e > 0.0 {
                Some(p.s1e / p.s3e)
            } else {
                None
            };
        }
        let mut usable: Vec<CuPoint> = pts
            .iter()
            .copied()
            .filter(|p| p.eps <= 15.0 + 1e-9)
            .collect();
        if usable.is_empty() {
            usable = pts.iter().take(1).copied().collect();
        }
        let fail_pt = if by_ratio {
            let cand: Vec<CuPoint> = usable
                .iter()
                .copied()
                .filter(|p| p.ratio.is_some() && p.dev > 0.0)
                .collect();
            if cand.is_empty() {
                max_by_key(&usable, |p| p.dev)
            } else {
                max_by_key(&cand, |p| p.ratio.unwrap_or(0.0))
            }
        } else {
            max_by_key(&usable, |p| p.dev)
        };
        let Some(fail_pt) = fail_pt else {
            return fail(py::NOT_CALCULABLE);
        };
        let s3_total = back_k.map(|b| cell_k - b);
        let w0 = water_content(
            num(spec.get("m_wet_before")),
            num(spec.get("m_dry")),
            Some(0.0),
        )?;
        let wf = water_content(
            num(spec.get("m_wet_after")),
            num(spec.get("m_dry")),
            Some(0.0),
        )?;
        let b = num(spec.get("b_value"));
        if b.is_some_and(|b| b < 0.95) {
            notes.push("A B-value is below 0.95; the specimen may not be fully saturated.".into());
        }
        results.push(CuResult {
            n: i + 1,
            cell: cell_k,
            back: back_k,
            s3t: s3_total,
            fail: fail_pt,
            w0,
            wf,
            b,
            a: if fail_pt.dev != 0.0 {
                Some(fail_pt.du / fail_pt.dev)
            } else {
                None
            },
        });
        let name = format!("Specimen {}", i + 1);
        let dev_pts: Vec<(f64, f64)> = pts.iter().map(|p| (p.eps, p.dev)).collect();
        let du_pts: Vec<(f64, f64)> = pts.iter().map(|p| (p.eps, p.du)).collect();
        let ratio_pts: Vec<(f64, f64)> = pts
            .iter()
            .filter_map(|p| p.ratio.map(|r| (p.eps, r)))
            .collect();
        let path_pts: Vec<(f64, f64)> = pts
            .iter()
            .map(|p| ((p.s1e + p.s3e) / 2.0, p.dev / 2.0))
            .collect();
        dev_curves.push(series_xy(&name, &dev_pts, "line", false));
        du_curves.push(series_xy(&name, &du_pts, "line", false));
        ratio_curves.push(series_xy(&name, &ratio_pts, "line", false));
        paths.push(series_xy(&name, &path_pts, "line", false));
    }
    if results.is_empty() {
        return fail("Enter the readings of at least one specimen");
    }
    let eff_pts: Vec<(f64, f64)> = results
        .iter()
        .map(|r| ((r.fail.s1e + r.fail.s3e) / 2.0, r.fail.dev / 2.0))
        .collect();
    let eff = strength_fit(&eff_pts)?;
    let mut tot: Option<StrengthFit> = None;
    if results.iter().all(|r| r.s3t.is_some()) {
        let pts: Vec<(f64, f64)> = results
            .iter()
            .map(|r| {
                let s3t = r.s3t.unwrap_or(0.0);
                (s3t + r.fail.dev / 2.0, r.fail.dev / 2.0)
            })
            .collect();
        tot = Some(strength_fit(&pts)?);
    }
    let mut values = vec![
        item("Effective cohesion c'", rf(eff.c, 1), "kPa"),
        item("Effective friction angle φ'", rf(eff.phi, 1), "°"),
    ];
    if let Some(t) = &tot {
        values.push(item("Total cohesion c", rf(t.c, 1), "kPa"));
        values.push(item("Total friction angle φ", rf(t.phi, 1), "°"));
    }
    let tbl = table(
        "Failure",
        &[
            "Specimen",
            "Cell pressure (kPa)",
            "Back pressure (kPa)",
            "Strain at failure (%)",
            "Deviator stress (kPa)",
            "σ3' (kPa)",
            "σ1' (kPa)",
            "Δu (kPa)",
            "Skempton A",
            "B-value",
            "Initial water content (%)",
            "Final water content (%)",
        ],
        results
            .iter()
            .map(|r| {
                vec![
                    int(r.n as i64),
                    rf(r.cell, 1),
                    rv(r.back, 1),
                    rf(r.fail.eps, 1),
                    rf(r.fail.dev, 1),
                    rf(r.fail.s3e, 1),
                    rf(r.fail.s1e, 1),
                    rf(r.fail.du, 1),
                    rv(r.a, 3),
                    cell_opt(r.b),
                    rv(r.w0, 2),
                    rv(r.wf, 2),
                ]
            })
            .collect(),
        None,
        None,
    );
    let eff_circles: Vec<(f64, f64)> = results.iter().map(|r| (r.fail.s3e, r.fail.s1e)).collect();
    let mut charts = vec![
        chart(
            "Deviator stress versus strain",
            axis("Axial strain (%)", false, false),
            axis("Deviator stress (kPa)", false, false),
            dev_curves,
        ),
        chart(
            "Excess pore pressure versus strain",
            axis("Axial strain (%)", false, false),
            axis("Δu (kPa)", false, false),
            du_curves,
        ),
        chart(
            "Effective stress ratio versus strain",
            axis("Axial strain (%)", false, false),
            axis("σ1'/σ3'", false, false),
            ratio_curves,
        ),
        mohr_chart(
            "Mohr circles (effective)",
            &eff_circles,
            eff.c,
            eff.phi,
            "σ'",
        )?,
    ];
    let mut pq = pq_chart("Effective stress paths", &eff_pts, &eff, "p' (kPa)")?;
    let mut all_series: Vec<Value> = paths
        .into_iter()
        .filter(|s| {
            s.get("points")
                .and_then(Value::as_array)
                .is_some_and(|p| !p.is_empty())
        })
        .collect();
    if let Some(Value::Array(existing)) = pq.get("series") {
        all_series.extend(existing.iter().cloned());
    }
    if let Value::Object(map) = &mut pq {
        map.insert("series".into(), Value::Array(all_series));
    }
    charts.push(pq);
    if let Some(t) = &tot {
        let circles: Vec<(f64, f64)> = results
            .iter()
            .map(|r| {
                let s3t = r.s3t.unwrap_or(0.0);
                (s3t, s3t + r.fail.dev)
            })
            .collect();
        charts.push(mohr_chart(
            "Mohr circles (total)",
            &circles,
            t.c,
            t.phi,
            "σ",
        )?);
    }
    notes.extend([
        "Consolidated dimensions: L = L0 (1 − εv/3), A = A0 (1 − 2εv/3); area corrected during shear: A = Ac / (1 − ε).".to_string(),
        "Effective stresses use the measured pore pressure; total stresses use the cell pressure minus the back pressure.".to_string(),
        "c and φ from a least-squares line through the failure points in p–q space: φ = asin(tan α), c = a / cos φ.".to_string(),
    ]);
    notes.extend(fit_notes(eff.case));
    if membrane {
        notes.push("The deviator stress is corrected for the membrane.".into());
    }
    let mut summary = vec![
        item("c'", rf(eff.c, 1), "kPa"),
        item("φ'", rf(eff.phi, 1), "°"),
    ];
    if let Some(t) = &tot {
        summary.push(item("c", rf(t.c, 1), "kPa"));
        summary.push(item("φ", rf(t.phi, 1), "°"));
    }
    Ok(Calc {
        summary,
        values,
        tables: vec![tbl],
        charts,
        notes,
        method: "ASTM D4767 consolidated-undrained triaxial with pore pressure".into(),
        lab: Some(lab_map(vec![
            ("c", tot.as_ref().map_or(Value::Null, |t| rf(t.c, 1))),
            ("phi", tot.as_ref().map_or(Value::Null, |t| rf(t.phi, 1))),
            ("c_eff", rf(eff.c, 1)),
            ("phi_eff", rf(eff.phi, 1)),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.13 direct shear

/// τ = c + σ tan φ by least squares; negative intercept → through the origin.
fn shear_fit(points: &[(f64, f64)]) -> CalcResult<StrengthFit> {
    let sig: Vec<f64> = points.iter().map(|p| p.0).collect();
    let tau: Vec<f64> = points.iter().map(|p| p.1).collect();
    if points.len() < 2 || py::fmax(&sig).unwrap_or(0.0) - py::fmin(&sig).unwrap_or(0.0) <= 1e-9 {
        return fail("At least two specimens with different normal stresses are needed");
    }
    let (a, b, r2) = linear_fit(&sig, &tau)?;
    if b <= 0.0 {
        return Ok(StrengthFit {
            c: py_sum(&tau) / tau.len() as f64,
            phi: 0.0,
            r2: Some(r2),
            case: "flat",
        });
    }
    if a < 0.0 {
        let st: Vec<f64> = points.iter().map(|(s, t)| s * t).collect();
        let ss: Vec<f64> = sig.iter().map(|s| s * s).collect();
        let slope = dv(py_sum(&st), py_sum(&ss))?;
        return Ok(StrengthFit {
            c: 0.0,
            phi: slope.atan().to_degrees(),
            r2: Some(r2),
            case: "origin",
        });
    }
    Ok(StrengthFit {
        c: a,
        phi: b.atan().to_degrees(),
        r2: Some(r2),
        case: "fit",
    })
}

struct DsResult {
    n: usize,
    sn: f64,
    peak: f64,
    x: f64,
    res: f64,
    w: Option<f64>,
    rho_m: Option<f64>,
    rho_d: Option<f64>,
    e: Option<f64>,
    sr: Option<f64>,
}

/// 05.13 Direct shear test (ASTM D3080) with peak and residual strength envelopes.
pub fn direct_shear(data: &Data) -> CalcResult<Value> {
    let newton = ring_newton(data, Some(0.12), "kgf")?;
    let sunit = choice(data, "stress_unit", "kgcm2");
    let template = choice(data, "conversion", "standard") == "template";
    let gs = opt_num(data, "gs", None);
    let specs: Vec<&Row> = rows(data, "specimens")
        .into_iter()
        .take(MAX_SPECIMENS)
        .collect();
    let rows_in: Vec<&Row> = rows(data, "readings")
        .into_iter()
        .filter(|r| num(r.get("displacement")).is_some())
        .collect();
    let readings_rows = sort_rows_by(rows_in, "displacement", false)?;
    let mut results: Vec<DsResult> = Vec::new();
    let mut curves = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let col = format!("dial_{}", i + 1);
        let mut readings: Vec<(f64, f64)> = Vec::new();
        for r in &readings_rows {
            if num(r.get(&col)).is_some() {
                let x = fget(r, "displacement")?;
                readings.push((x, fget(r, &col)?));
            }
        }
        if readings.is_empty() {
            continue;
        }
        let Some(sn) = num(spec.get("normal_stress")) else {
            return fail("Normal stress is required");
        };
        let area = py::f_or(num(spec.get("area")), 28.27);
        if area <= 0.0 {
            return fail("The shear box area must be greater than zero");
        }
        let sn_kpa = if template && sunit != "kpa" {
            sn * 98.1
        } else {
            to_kpa(sn, &sunit)
        };
        let factor = 10.0 * (if template { 102.0 / KPA_PER_KGCM2 } else { 1.0 }); // N/cm² → kPa (template: ×102 per kg/cm²)
        let pts: Vec<(f64, f64)> = readings
            .iter()
            .map(|(x, dial)| (*x, dial * newton / area * factor))
            .collect();
        let peak = max_by_key(&pts, |p| p.1).unwrap_or((0.0, 0.0));
        let resid = pts[pts.len() - 1];
        let w = row_w(spec, "")?;
        let vol = num(spec.get("volume"));
        let m_wet = num(spec.get("m_wet"));
        let tare = py::f_or(num(spec.get("m_tare")), 0.0);
        let rho_m = match (m_wet, vol) {
            (Some(m), Some(v)) if v != 0.0 => Some((m - tare) / v),
            _ => None,
        };
        let rho_d = match (rho_m, w) {
            (Some(r), Some(w)) => Some(r / (1.0 + w / 100.0)),
            _ => None,
        };
        let e = match (gs, rho_d) {
            (Some(g), Some(r)) if g != 0.0 && r != 0.0 => Some(g / r - 1.0),
            _ => None,
        };
        let sr = match (e, w, gs) {
            (Some(e), Some(w), Some(g)) if e != 0.0 && g != 0.0 && e > 0.0 => {
                Some(py::min2(w * g / e, 100.0))
            }
            _ => None,
        };
        results.push(DsResult {
            n: i + 1,
            sn: sn_kpa,
            peak: peak.1,
            x: peak.0,
            res: resid.1,
            w,
            rho_m,
            rho_d,
            e,
            sr,
        });
        curves.push(series_xy(
            &format!("Specimen {}", i + 1),
            &pts,
            "line",
            false,
        ));
    }
    if results.is_empty() {
        return fail("Enter the readings of at least one specimen");
    }
    let peaks: Vec<(f64, f64)> = results.iter().map(|r| (r.sn, r.peak)).collect();
    let fit = shear_fit(&peaks)?;
    let residuals: Vec<(f64, f64)> = results.iter().map(|r| (r.sn, r.res)).collect();
    let res_fit = if results.iter().all(|r| r.res < r.peak) {
        shear_fit(&residuals).ok()
    } else {
        None
    };
    let mut values = vec![
        item("Cohesion c", rf(fit.c, 1), "kPa"),
        item("Friction angle φ", rf(fit.phi, 1), "°"),
        item("Coefficient of determination R²", rv(fit.r2, 3), ""),
    ];
    let mut notes = vec![
        "Peak shear stress per specimen; c and φ from a least-squares line τ = c + σ tan φ."
            .to_string(),
    ];
    if let Some(r2) = fit.r2 {
        if results.len() > 2 && r2 < 0.9 {
            notes.push("R² is below 0.90; check the specimens.".into());
        }
    }
    if let Some(rfit) = &res_fit {
        values.push(item("Residual cohesion", rf(rfit.c, 1), "kPa"));
        values.push(item("Residual friction angle", rf(rfit.phi, 1), "°"));
        notes.push("Residual strength is taken from the last reading of each specimen.".into());
    }
    if fit.case == "origin" {
        notes.push(
            "The fitted intercept was negative; the envelope is taken through the origin.".into(),
        );
    }
    if template {
        notes.push("Template conversion: shear stress × 102 and normal stress × 98.1 per kg/cm² (the standard factor is 98.0665).".into());
    }
    if results.len() < 3 {
        notes.push("The standard asks for at least three specimens.".into());
    }
    let tbl = table(
        "Specimens",
        &[
            "Specimen",
            "Normal stress (kPa)",
            "Peak shear stress (kPa)",
            "Displacement at peak (mm)",
            "Residual shear stress (kPa)",
            "Water content w (%)",
            "Bulk density ρ (g/cm³)",
            "Dry density ρd (g/cm³)",
            "Void ratio e",
            "Degree of saturation Sr (%)",
        ],
        results
            .iter()
            .map(|r| {
                vec![
                    int(r.n as i64),
                    rf(r.sn, 1),
                    rf(r.peak, 2),
                    cell(r.x),
                    rf(r.res, 2),
                    rv(r.w, 2),
                    rv(r.rho_m, 3),
                    rv(r.rho_d, 3),
                    rv(r.e, 3),
                    rv(r.sr, 1),
                ]
            })
            .collect(),
        Some(&[
            "Specimen",
            "Normal stress (kPa)",
            "Peak shear stress (kPa)",
            "Residual shear stress (kPa)",
        ]),
        None,
    );
    let sns: Vec<f64> = results.iter().map(|r| r.sn).collect();
    let top = py::fmax(&sns).unwrap_or(0.0) * 1.2;
    let mut env = vec![
        series_xy("Peak", &peaks, "points", false),
        series_xy(
            "Peak envelope",
            &[
                (0.0, fit.c),
                (top, fit.c + top * py::tan(fit.phi.to_radians())?),
            ],
            "line",
            false,
        ),
    ];
    if let Some(rfit) = &res_fit {
        env.push(series_xy("Residual", &residuals, "points", false));
        env.push(series_xy(
            "Residual envelope",
            &[
                (0.0, rfit.c),
                (top, rfit.c + top * py::tan(rfit.phi.to_radians())?),
            ],
            "line",
            true,
        ));
    }
    let charts = vec![
        chart(
            "Shear stress versus displacement",
            axis("Horizontal displacement (mm)", false, false),
            axis("Shear stress τ (kPa)", false, false),
            curves,
        ),
        chart(
            "Strength envelope",
            axis("Normal stress σ (kPa)", false, false),
            axis("Shear stress τ (kPa)", false, false),
            env,
        ),
    ];
    Ok(Calc {
        summary: vec![
            item("c", rf(fit.c, 1), "kPa"),
            item("φ", rf(fit.phi, 1), "°"),
        ],
        values,
        tables: vec![tbl],
        charts,
        notes,
        method: "ASTM D3080 / SNI 2813:2008 direct shear".into(),
        lab: Some(lab_map(vec![("c", rf(fit.c, 1)), ("phi", rf(fit.phi, 1))])),
    }
    .to_value())
}
