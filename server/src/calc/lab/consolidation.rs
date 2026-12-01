//! 05.14 one-dimensional consolidation and 05.15 one-dimensional swell (method C).

use super::basic::lab_map;
use super::py::{self, dv, fail, fget, log10, pw, sqrt};
use super::*;
use crate::calcbase::{
    axis, chart, fmt_g, interpolate, item, linear_fit, num, rnd, s, series_xy, table, Calc,
};
use std::f64::consts::PI;

/// Result of a time-curve fit: the time (t90 for Taylor, t50 for Casagrande, in the unit of the
/// times) and the dial readings at 0 % and 100 % primary consolidation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeFit {
    pub t: f64,
    pub d0: f64,
    pub d100: f64,
}

/// `sorted((t, d) for t, d in zip(times, dials) if t > 0)`.
fn positive_pairs(times: &[f64], dials: &[f64]) -> Vec<(f64, f64)> {
    let mut pts: Vec<(f64, f64)> = times
        .iter()
        .zip(dials)
        .filter(|(t, _)| **t > 0.0)
        .map(|(t, d)| (*t, *d))
        .collect();
    pts.sort_by(py::cmp_pair);
    pts
}

/// Square-root-of-time method (Taylor). `None` when the readings do not define t90.
pub fn taylor_t90(times: &[f64], dials: &[f64]) -> CalcResult<Option<TimeFit>> {
    let pts = positive_pairs(times, dials);
    if pts.len() < 5 {
        return Ok(None);
    }
    let sign = if pts[pts.len() - 1].1 >= pts[0].1 {
        1.0
    } else {
        -1.0
    };
    // min(zip(times, dials))[1]: the smallest (t, d) pair, the first of equal ones.
    let mut first_pair: Option<(f64, f64)> = None;
    for pair in times.iter().zip(dials).map(|(t, d)| (*t, *d)) {
        match first_pair {
            None => first_pair = Some(pair),
            Some(best) if py::cmp_pair(&pair, &best) == std::cmp::Ordering::Less => {
                first_pair = Some(pair)
            }
            _ => {}
        }
    }
    let first = first_pair.map_or(0.0, |p| p.1);
    let xs = pts
        .iter()
        .map(|(t, _)| sqrt(*t))
        .collect::<CalcResult<Vec<f64>>>()?;
    let ys: Vec<f64> = pts.iter().map(|(_, d)| sign * (d - first)).collect();
    let total = ys[ys.len() - 1];
    // Early straight part: √t between 0.7 and 3 √min and within the first 60 % of the movement;
    // otherwise the readings up to 60 % of the movement; at least three readings.
    let pairs: Vec<(f64, f64)> = xs.iter().copied().zip(ys.iter().copied()).collect();
    let mut early: Vec<(f64, f64)> = pairs
        .iter()
        .copied()
        .filter(|(x, y)| 0.7 <= *x && *x <= 3.0 && *y <= 0.6 * total)
        .collect();
    if early.len() < 3 {
        early = pairs
            .iter()
            .copied()
            .filter(|(_, y)| *y <= 0.6 * total)
            .collect();
    }
    if early.len() < 3 {
        early = pairs.iter().take(3).copied().collect();
    }
    let ex: Vec<f64> = early.iter().map(|p| p.0).collect();
    let ey: Vec<f64> = early.iter().map(|p| p.1).collect();
    let (a, b, _) = linear_fit(&ex, &ey)?;
    if b <= 0.0 {
        return Ok(None);
    }
    let slope = b / 1.15;
    for i in 1..xs.len() {
        let f0 = ys[i - 1] - (a + slope * xs[i - 1]);
        let f1 = ys[i] - (a + slope * xs[i]);
        if f0 >= 0.0 && 0.0 > f1 {
            let x90 = xs[i - 1] + f0 / (f0 - f1) * (xs[i] - xs[i - 1]);
            let d90 = a + slope * x90;
            let d100 = a + (d90 - a) / 0.9;
            return Ok(Some(TimeFit {
                t: pw(x90, 2.0)?,
                d0: first + sign * a,
                d100: first + sign * d100,
            }));
        }
    }
    Ok(None)
}

/// Logarithm-of-time method (Casagrande). `None` when the readings do not define t50.
pub fn casagrande_t50(times: &[f64], dials: &[f64]) -> CalcResult<Option<TimeFit>> {
    let pts = positive_pairs(times, dials);
    if pts.len() < 6 {
        return Ok(None);
    }
    let n = pts.len();
    let sign = if pts[n - 1].1 >= pts[0].1 { 1.0 } else { -1.0 };
    let ts: Vec<f64> = pts.iter().map(|p| p.0).collect();
    let ds: Vec<f64> = pts.iter().map(|p| sign * p.1).collect();
    let lts = ts
        .iter()
        .map(|t| log10(*t))
        .collect::<CalcResult<Vec<f64>>>()?;
    // Corrected zero from t1 and 4 t1 (parabolic start).
    let t1 = if ts[0] <= 0.25 && ts[n - 1] >= 1.0 {
        0.25
    } else {
        ts[0]
    };
    let d_t1 = interpolate(log10(t1)?, &lts, &ds);
    let d_4t1 = interpolate(log10(4.0 * t1)?, &lts, &ds);
    let (Some(d_t1), Some(d_4t1)) = (d_t1, d_4t1) else {
        return Ok(None);
    };
    let d0 = d_t1 - (d_4t1 - d_t1);
    // Steepest tangent of the primary part and the secondary line through the last two readings.
    let slopes = (0..n - 3)
        .map(|i| dv(ds[i + 1] - ds[i], lts[i + 1] - lts[i]))
        .collect::<CalcResult<Vec<f64>>>()?;
    let Some(k) = py::argmax(&slopes) else {
        return Ok(None);
    };
    let (s1, x1, y1) = (slopes[k], lts[k], ds[k]);
    let s2 = dv(ds[n - 1] - ds[n - 2], lts[n - 1] - lts[n - 2])?;
    if s1 <= s2 {
        return Ok(None);
    }
    let xi = (ds[n - 1] - s2 * lts[n - 1] - y1 + s1 * x1) / (s1 - s2);
    let d100 = y1 + s1 * (xi - x1);
    let d50 = (d0 + d100) / 2.0;
    let Some(t50) = log_interp_x(d50, &ts, &ds)? else {
        return Ok(None);
    };
    Ok(Some(TimeFit {
        t: t50,
        d0: sign * d0,
        d100: sign * d100,
    }))
}

/// The Casagrande construction of [`preconsolidation`], in normalised coordinates.
#[derive(Debug, Clone)]
pub struct Preconsolidation {
    /// σ'p in the unit of the pressures.
    pub pc: f64,
    pub e_pc: f64,
    /// The point of maximum curvature (pressure, void ratio).
    pub point: (f64, f64),
    pub slope: f64,
    pub bis: f64,
    pub xm: f64,
    pub ym: f64,
    pub xi: f64,
    x_lo: f64,
    x_hi: f64,
    y_lo: f64,
    y_hi: f64,
}

impl Preconsolidation {
    /// Pressure and void ratio of a point in the normalised coordinates.
    pub fn real(&self, x: f64, y: f64) -> CalcResult<(f64, f64)> {
        Ok((
            pw(10.0, self.x_lo + x * (self.x_hi - self.x_lo))?,
            self.y_lo + y * (self.y_hi - self.y_lo),
        ))
    }
}

/// Casagrande construction on a shape-preserving cubic (PCHIP) of e–log σ, both axes normalised.
///
/// Point of maximum curvature → horizontal line and tangent → bisector; σ'p where the
/// bisector meets the virgin line through the last two loading points.
pub fn preconsolidation(pressures: &[f64], voids: &[f64]) -> CalcResult<Option<Preconsolidation>> {
    let mut pts: Vec<(f64, f64)> = Vec::new();
    for (p, e) in pressures.iter().zip(voids) {
        if *p > 0.0 {
            pts.push((log10(*p)?, *e));
        }
    }
    if pts.len() < 4 {
        return Ok(None);
    }
    let xs: Vec<f64> = pts.iter().map(|p| p.0).collect();
    let ys: Vec<f64> = pts.iter().map(|p| p.1).collect();
    let (x_lo, x_hi) = (py::fmin(&xs).unwrap_or(0.0), py::fmax(&xs).unwrap_or(0.0));
    let (y_lo, y_hi) = (py::fmin(&ys).unwrap_or(0.0), py::fmax(&ys).unwrap_or(0.0));
    if x_hi - x_lo <= 0.0 || y_hi - y_lo <= 0.0 {
        return Ok(None);
    }
    let xn: Vec<f64> = xs.iter().map(|x| (x - x_lo) / (x_hi - x_lo)).collect();
    let yn: Vec<f64> = ys.iter().map(|y| (y - y_lo) / (y_hi - y_lo)).collect();
    let sp = Pchip::new(&xn, &yn)?;
    let n = xn.len();
    let mut best: Option<(f64, f64)> = None;
    let end = xn[n - 2];
    for k in 1..400 {
        let x = xn[0] + (end - xn[0]) * k as f64 / 400.0;
        let (_, d1, d2) = sp.eval(x)?;
        let kappa = -d2 / pw(1.0 + d1 * d1, 1.5)?;
        if best.is_none_or(|b| kappa > b.0) {
            best = Some((kappa, x));
        }
    }
    let Some(best) = best.filter(|b| b.0 > 0.0) else {
        return Ok(None);
    };
    let xm = best.1;
    let (ym, slope, _) = sp.eval(xm)?;
    let bis = py::tan(slope.atan() / 2.0)?;
    let sv = (yn[n - 1] - yn[n - 2]) / (xn[n - 1] - xn[n - 2]);
    if (bis - sv).abs() < 1e-12 {
        return Ok(None);
    }
    let xi = (yn[n - 1] - sv * xn[n - 1] - ym + bis * xm) / (bis - sv);
    if !(xn[0] <= xi && xi <= xn[n - 1]) {
        return Ok(None);
    }
    let mut out = Preconsolidation {
        pc: 0.0,
        e_pc: 0.0,
        point: (0.0, 0.0),
        slope,
        bis,
        xm,
        ym,
        xi,
        x_lo,
        x_hi,
        y_lo,
        y_hi,
    };
    let (pc, epc) = out.real(xi, ym + bis * (xi - xm))?;
    out.point = out.real(xm, ym)?;
    out.pc = pc;
    out.e_pc = epc;
    Ok(Some(out))
}

struct Increment {
    p: f64,
    dial: f64,
    h: f64,
    e: f64,
    hdr: f64,
    av: Option<f64>,
    mv: Option<f64>,
    cv: Option<f64>,
    t: Option<f64>,
    k: Option<f64>,
    loading: bool,
}

/// 05.14 Oedometer test (ASTM D2435): e–log p curve, Cc, Cr, σ'p and cv.
pub fn consolidation(data: &Data) -> CalcResult<Value> {
    let h0 = need_pos(data, "h0", "Initial height")?;
    let dia = need_pos(data, "diameter", "Diameter")?;
    let gs = need_pos(data, "gs", "Specific gravity Gs")?;
    let m_tare = py::f_or(opt_num(data, "m_tare", Some(0.0)), 0.0);
    let m_dry = need_pos(data, "m_dry_after", "Container + dry soil after test")?;
    let sunit = choice(data, "stress_unit", "kgcm2");
    let dial0 = py::f_or(opt_num(data, "dial_zero", Some(0.0)), 0.0);
    let area = PI / 4.0 * pw(dia / 10.0, 2.0)?; // cm²
    let vol = area * h0 / 10.0;
    let ws = m_dry - m_tare;
    if ws <= 0.0 {
        return fail("The dry soil mass must be greater than the container mass");
    }
    let hs = ws / (area * gs) * 10.0; // mm, height of solids
    if hs >= h0 {
        return fail("The height of solids exceeds the specimen height; check the masses");
    }
    let e0 = (h0 - hs) / hs;
    let (m_ring, m_ring_soil) = (
        opt_num(data, "m_ring", None),
        opt_num(data, "m_ring_soil", None),
    );
    let (mut w0, mut rho0) = (None, None);
    if let (Some(mr), Some(mrs)) = (m_ring, m_ring_soil) {
        w0 = Some(((mrs - mr) - ws) / ws * 100.0);
        rho0 = Some((mrs - mr) / vol);
    }
    let m_wet_after = opt_num(data, "m_wet_after", None);
    let wf = m_wet_after.map(|m| (m - m_dry) / ws * 100.0);
    let incs: Vec<&Row> = rows(data, "increments")
        .into_iter()
        .filter(|r| num(r.get("pressure")).is_some() && num(r.get("dial")).is_some())
        .collect();
    if incs.is_empty() {
        return fail("Enter the load increments");
    }
    // Time readings, grouped by the pressure of their increment.
    let mut timed: Vec<(f64, Vec<(f64, f64)>)> = Vec::new();
    for r in rows(data, "time_readings") {
        let (p, t, dd) = (
            num(r.get("pressure")),
            num(r.get("t_min")),
            num(r.get("dial")),
        );
        if let (Some(p), Some(t), Some(dd)) = (p, t, dd) {
            let key = to_kpa(p, &sunit);
            match timed.iter_mut().find(|(k, _)| *k == key) {
                Some((_, list)) => list.push((t, dd)),
                None => timed.push((key, vec![(t, dd)])),
            }
        }
    }
    let cv_method = choice(data, "cv_method", "taylor");
    let mut rows_out: Vec<Increment> = Vec::new();
    let mut load_pts: Vec<(f64, f64)> = Vec::new();
    let mut unload_pts: Vec<(f64, f64)> = Vec::new();
    let (mut h_prev, mut e_prev, mut p_prev, mut p_max) = (h0, e0, 0.0, 0.0);
    let mut time_charts = Vec::new();
    for r in &incs {
        let p = to_kpa(fget(r, "pressure")?, &sunit);
        let dial = fget(r, "dial")?;
        let h = h0 - (dial - dial0);
        let e = (h - hs) / hs;
        let loading = p > p_max;
        let hdr = (h_prev + h) / 4.0 / 10.0; // cm, double drainage
        let dp = (p - p_prev) / 1000.0; // MPa
        let av = if dp > 0.0 {
            Some((e_prev - e) / dp)
        } else {
            None
        }; // 1/MPa = m²/MN
        let mv = match av {
            Some(a) => Some(dv(a, 1.0 + e_prev)?),
            None => None,
        };
        let mut cv = num(r.get("cv")); // cm²/s, entered from the laboratory's own time curve
        let mut t_used = None;
        if let Some((_, list)) = timed.iter().find(|(k, _)| *k == p) {
            let mut readings = list.clone();
            readings.sort_by(py::cmp_pair);
            let tt: Vec<f64> = readings.iter().map(|x| x.0).collect();
            let dl: Vec<f64> = readings.iter().map(|x| x.1).collect();
            let tay = taylor_t90(&tt, &dl)?;
            let cas = casagrande_t50(&tt, &dl)?;
            let hdr2 = pw(hdr, 2.0)?;
            let mut cv_time = None;
            if let (true, Some(c)) = (cv_method == "casagrande", cas) {
                cv_time = Some(dv(0.197 * hdr2, c.t * 60.0)?);
                t_used = Some(c.t);
            } else if let Some(tf) = tay {
                cv_time = Some(dv(0.848 * hdr2, tf.t * 60.0)?);
                t_used = Some(tf.t);
            } else if let Some(c) = cas {
                cv_time = Some(dv(0.197 * hdr2, c.t * 60.0)?);
                t_used = Some(c.t);
            }
            if cv.is_none() {
                cv = cv_time;
            }
            let label = format!("{} kPa", fmt_g(rd(Some(p), 1).unwrap_or(f64::NAN)));
            let dmin = py::fmin(&dl).unwrap_or(0.0);
            let dmax = py::fmax(&dl).unwrap_or(0.0);
            let root_pts = readings
                .iter()
                .filter(|(t, _)| *t >= 0.0)
                .map(|(t, d)| Ok((sqrt(*t)?, *d)))
                .collect::<CalcResult<Vec<(f64, f64)>>>()?;
            let mut root = vec![series_xy(&label, &root_pts, "both", false)];
            if let Some(tf) = tay {
                let x = sqrt(tf.t)?;
                root.push(series_xy("t90", &[(x, dmin), (x, dmax)], "line", true));
            }
            let log_pts: Vec<(f64, f64)> =
                readings.iter().copied().filter(|(t, _)| *t > 0.0).collect();
            let mut logt = vec![series_xy(&label, &log_pts, "both", false)];
            if let Some(c) = cas {
                logt.push(series_xy("t50", &[(c.t, dmin), (c.t, dmax)], "line", true));
            }
            time_charts.push(chart(
                "Time curve (square root of time)",
                axis("√t (√min)", false, false),
                axis("Dial reading (mm)", false, true),
                root,
            ));
            time_charts.push(chart(
                "Time curve (log time)",
                axis("Time (min)", true, false),
                axis("Dial reading (mm)", false, true),
                logt,
            ));
        }
        if cv.is_none() && num(r.get("t90")).is_some() && fget(r, "t90")? > 0.0 {
            let t = fget(r, "t90")?;
            t_used = Some(t);
            cv = Some(dv(0.848 * pw(hdr, 2.0)?, t * 60.0)?);
        }
        let k = match (cv, mv) {
            (Some(c), Some(m)) if m > 0.0 => Some(c * 1e-4 * m * 1e-3 * 9.81 * 100.0), // cm/s
            _ => None,
        };
        rows_out.push(Increment {
            p,
            dial,
            h,
            e,
            hdr,
            av: if loading { av } else { None },
            mv: if loading { mv } else { None },
            cv,
            t: t_used,
            k: if loading { k } else { None },
            loading,
        });
        if loading {
            load_pts.push((p, e));
        } else {
            unload_pts.push((p, e));
        }
        p_max = py::max2(p_max, p);
        h_prev = h;
        e_prev = e;
        p_prev = p;
    }
    let positive: Vec<(f64, f64)> = load_pts.iter().copied().filter(|(p, _)| *p > 0.0).collect();
    let mut notes: Vec<String> = Vec::new();
    // Compression index: virgin line through the last two loading points (or regression over the last three).
    let mut cc = None;
    if positive.len() >= 2 {
        if choice(data, "cc_points", "last2") == "last3" && positive.len() >= 3 {
            let last = &positive[positive.len() - 3..];
            let lx = last
                .iter()
                .map(|(p, _)| log10(*p))
                .collect::<CalcResult<Vec<f64>>>()?;
            let ly: Vec<f64> = last.iter().map(|(_, e)| *e).collect();
            let (_, slope, _) = linear_fit(&lx, &ly)?;
            cc = Some(-slope);
        } else {
            let (p1, e1) = positive[positive.len() - 2];
            let (p2, e2) = positive[positive.len() - 1];
            let l2 = log10(p2)?;
            let l1 = log10(p1)?;
            cc = Some(dv(e1 - e2, l2 - l1)?);
        }
    }
    let unl: Vec<(f64, f64)> = unload_pts
        .iter()
        .copied()
        .filter(|(p, _)| *p > 0.0)
        .collect();
    let mut cr = None;
    if unl.len() >= 2 {
        let (p1, e1) = unl[0];
        let (p2, e2) = unl[unl.len() - 1];
        if p1 != p2 {
            let l1 = log10(p1)?;
            let l2 = log10(p2)?;
            cr = Some(dv(e2 - e1, l1 - l2)?);
        }
    }
    let pps: Vec<f64> = positive.iter().map(|p| p.0).collect();
    let pes: Vec<f64> = positive.iter().map(|p| p.1).collect();
    let pre = preconsolidation(&pps, &pes)?;
    let mut pc = pre.as_ref().map(|p| p.pc);
    let manual_pc = opt_num(data, "pc_manual", None);
    if let Some(m) = manual_pc {
        pc = Some(to_kpa(m, &sunit));
        notes.push("The preconsolidation pressure was entered manually.".into());
    } else if pc.is_none() {
        notes.push(
            "The preconsolidation pressure could not be found from the curve; enter it manually."
                .into(),
        );
    }
    let sv0 = opt_num(data, "sigma_v0", None);
    let sv0_t = sv0.filter(|v| *v != 0.0);
    let ocr = match (pc, sv0_t) {
        (Some(pc), Some(sv)) => Some(dv(pc, to_kpa(sv, &sunit))?),
        _ => None,
    };
    let reference = match sv0_t {
        Some(sv) => Some(to_kpa(sv, &sunit)),
        None => pc,
    };
    let cv_rows: Vec<&Increment> = rows_out
        .iter()
        .filter(|r| r.loading && r.cv.is_some())
        .collect();
    let mut cv_pick = None;
    if !cv_rows.is_empty() {
        let above = cv_rows
            .iter()
            .find(|r| reference.is_some_and(|rf| r.p >= rf));
        cv_pick = above.unwrap_or(&cv_rows[cv_rows.len() - 1]).cv;
    }
    let cv_year = cv_pick.map(|c| c * 3153.6);
    let ef = rows_out[rows_out.len() - 1].e;
    let mut values = vec![
        item("Initial void ratio e0", rf(e0, 4), ""),
        item("Compression index Cc", rv(cc, 3), ""),
        item("Recompression index Cr", rv(cr, 3), ""),
        item("Preconsolidation pressure σ'p", rv(pc, 1), "kPa"),
        item("Overconsolidation ratio OCR", rv(ocr, 2), ""),
        item(
            "Coefficient of consolidation cv",
            opt(rnd(cv_year, 3)),
            "m²/year",
        ),
        item(
            "Compression ratio Cc/(1+e0)",
            rv(cc.map(|c| c / (1.0 + e0)), 3),
            "",
        ),
        item("Height of solids Hs", rf(hs, 4), "mm"),
        item("Initial water content w0", rv(w0, 2), "%"),
        item("Final water content wf", rv(wf, 2), "%"),
        item("Initial bulk density ρ0", rv(rho0, 3), "g/cm³"),
        item("Initial dry density ρd0", rf(ws / vol, 3), "g/cm³"),
        item("Final void ratio ef", rf(ef, 4), ""),
    ];
    if let Some(w0) = w0 {
        values.push(item(
            "Initial degree of saturation",
            rf(py::min2(w0 * gs / e0, 100.0), 1),
            "%",
        ));
    }
    if let Some(wf) = wf {
        if ef > 0.0 {
            values.push(item(
                "Final degree of saturation",
                rf(py::min2(wf * gs / ef, 100.0), 1),
                "%",
            ));
        }
    }
    let tbl = table(
        "Load increments",
        &[
            "Pressure (kPa)",
            "Dial (mm)",
            "Height (mm)",
            "Void ratio e",
            "Drainage path Hdr (cm)",
            "av (m²/MN)",
            "mv (m²/MN)",
            "t90 or t50 (min)",
            "cv (cm²/s)",
            "cv (m²/year)",
            "k (cm/s)",
        ],
        rows_out
            .iter()
            .map(|r| {
                vec![
                    rf(r.p, 1),
                    cell(r.dial),
                    rf(r.h, 3),
                    rf(r.e, 4),
                    rf(r.hdr, 4),
                    opt(rnd(r.av, 3)),
                    opt(rnd(r.mv, 3)),
                    opt(rnd(r.t, 3)),
                    opt(rnd(r.cv, 3)),
                    opt(rnd(r.cv.map(|c| c * 3153.6), 3)),
                    opt(rnd(r.k, 3)),
                ]
            })
            .collect(),
        Some(&[
            "Pressure (kPa)",
            "Void ratio e",
            "mv (m²/MN)",
            "cv (m²/year)",
            "k (cm/s)",
        ]),
        None,
    );
    let mut elog = vec![
        series_xy("Loading", &positive, "both", false),
        series_xy("Unloading", &unl, "both", true),
    ];
    if let (Some(pre), None) = (&pre, manual_pc) {
        let (xm, ym) = (pre.xm, pre.ym);
        let tx = py::min2(1.0, xm + 0.3);
        elog.push(series_xy(
            "Horizontal line",
            &[pre.real(xm, ym)?, pre.real(1.0, ym)?],
            "line",
            true,
        ));
        elog.push(series_xy(
            "Tangent",
            &[pre.real(xm, ym)?, pre.real(tx, ym + pre.slope * (tx - xm))?],
            "line",
            true,
        ));
        elog.push(series_xy(
            "Bisector",
            &[
                pre.real(xm, ym)?,
                pre.real(pre.xi, ym + pre.bis * (pre.xi - xm))?,
            ],
            "line",
            true,
        ));
        elog.push(series_xy(
            "Virgin line",
            &[
                (pc.unwrap_or(pre.pc), pre.e_pc),
                positive[positive.len() - 1],
            ],
            "line",
            true,
        ));
    }
    if let Some(pc) = pc {
        let (Some(lo), Some(hi)) = (py::fmin(&pes), py::fmax(&pes)) else {
            return fail("min() iterable argument is empty");
        };
        elog.push(series_xy("σ'p", &[(pc, lo), (pc, hi)], "line", true));
    }
    let mut charts = vec![chart(
        "e–log p curve",
        axis("Effective pressure (kPa)", true, false),
        axis("Void ratio e", false, false),
        elog,
    )];
    let cvs: Vec<(f64, f64)> = rows_out
        .iter()
        .filter(|r| r.loading && r.p > 0.0)
        .filter_map(|r| r.cv.map(|c| (r.p, c * 3153.6)))
        .collect();
    if !cvs.is_empty() {
        charts.push(chart(
            "cv versus pressure",
            axis("Effective pressure (kPa)", true, false),
            axis("cv (m²/year)", false, false),
            vec![series_xy("cv", &cvs, "both", false)],
        ));
    }
    charts.extend(time_charts);
    notes.extend([
        "Void ratio from the height of solids: e = (H − Hs) / Hs, Hs = Ws / (A · Gs).".to_string(),
        "Cc from the last loading points; Cr from the unloading branch; σ'p by the Casagrande construction on a smooth curve through the loading points.".to_string(),
        "cv = 0.848 Hdr² / t90 (square root of time) or 0.197 Hdr² / t50 (log time), double drainage.".to_string(),
    ]);
    if cv_pick.is_some() {
        notes.push("cv for the summary is taken at the first load increment above the in-situ stress (or σ'p when it is not given).".into());
    }
    Ok(Calc {
        summary: vec![
            item("Cc", rv(cc, 3), ""),
            item("e0", rf(e0, 3), ""),
            item("σ'p", rv(pc, 0), "kPa"),
        ],
        values,
        tables: vec![tbl],
        charts,
        notes,
        method: "ASTM D2435 / SNI 2475:2008 incremental loading oedometer".into(),
        lab: Some(lab_map(vec![
            ("cc", rv(cc, 3)),
            ("cr", rv(cr, 3)),
            ("e0", rf(e0, 4)),
            ("pc", rv(pc, 1)),
            ("cv", opt(rnd(cv_year, 3))),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.15 swell

struct Step {
    p: f64,
    h: f64,
    e: f64,
    phase: String,
    strain: f64,
    dial: f64,
}

/// 05.15 One-dimensional swell (ASTM D4546 method C): swell on wetting and swell pressure.
pub fn swelling(data: &Data) -> CalcResult<Value> {
    let h0 = need_pos(data, "h0", "Initial height")?;
    let dia = need_pos(data, "diameter", "Diameter")?;
    let gs = need_pos(data, "gs", "Specific gravity Gs")?;
    let m_tare = py::f_or(opt_num(data, "m_tare", Some(0.0)), 0.0);
    let m_dry = need_pos(data, "m_dry_after", "Container + dry soil after test")?;
    let dial0 = py::f_or(opt_num(data, "dial_zero", Some(0.0)), 0.0);
    let area = PI / 4.0 * pw(dia / 10.0, 2.0)?;
    let vol = area * h0 / 10.0;
    let ws = m_dry - m_tare;
    if ws <= 0.0 {
        return fail("The dry soil mass must be greater than the container mass");
    }
    let hs = ws / (area * gs) * 10.0;
    if hs >= h0 {
        return fail("The height of solids exceeds the specimen height; check the masses");
    }
    let steps: Vec<&Row> = rows(data, "steps")
        .into_iter()
        .filter(|r| num(r.get("stress")).is_some() && num(r.get("dial")).is_some())
        .collect();
    if steps.is_empty() {
        return fail("Enter the load steps");
    }
    let mut rows_out: Vec<Step> = Vec::new();
    for r in &steps {
        let h = h0 - (fget(r, "dial")? - dial0);
        let p = fget(r, "stress")?;
        let dial = fget(r, "dial")?;
        rows_out.push(Step {
            p,
            h,
            e: (h - hs) / hs,
            phase: py::py_str(&py::v_or(r.get("phase"), s(""))),
            strain: (h0 - h) / h0 * 100.0,
            dial,
        });
    }
    let before = rows_out.iter().find(|r| r.phase == "before_wetting");
    let after_i = rows_out.iter().position(|r| r.phase == "after_wetting");
    let (Some(before), Some(after_i)) = (before, after_i) else {
        return fail(
            "Mark the step at the vertical stress before wetting and the step after wetting",
        );
    };
    let after = &rows_out[after_i];
    let (h1, h2) = (before.h, after.h);
    let swell = dv(h2 - h1, h1)? * 100.0;
    // Swell pressure: stress at which loading after wetting brings the void ratio back to its value before wetting.
    let post: Vec<&Step> = rows_out[after_i..]
        .iter()
        .filter(|r| matches!(r.phase.as_str(), "after_wetting" | "load" | "") && r.p > 0.0)
        .collect();
    let sp = if post.len() >= 2 {
        let ps: Vec<f64> = post.iter().map(|r| r.p).collect();
        let es: Vec<f64> = post.iter().map(|r| r.e).collect();
        log_interp_x(before.e, &ps, &es)?
    } else {
        None
    };
    let mut notes = vec![
        "Swell = (h2 − h1) / h1 with h1 the height before and h2 the height after wetting under the same stress.".to_string(),
        "Swell pressure: the stress at which loading after wetting returns the void ratio to its value before wetting (log-linear interpolation).".to_string(),
    ];
    if swell <= 0.0 {
        notes.push("The specimen did not swell on wetting.".into());
    }
    if sp.is_none() && swell > 0.0 {
        notes.push("The loading after wetting does not reach the void ratio before wetting; load further to find the swell pressure.".into());
    }
    let (m_ring, m_ring_soil) = (
        opt_num(data, "m_ring", None),
        opt_num(data, "m_ring_soil", None),
    );
    let (mut wi, mut rho_i) = (None, None);
    if let (Some(mr), Some(mrs)) = (m_ring, m_ring_soil) {
        wi = Some(((mrs - mr) - ws) / ws * 100.0);
        rho_i = Some((mrs - mr) / vol);
    }
    let m_wet_after = opt_num(data, "m_wet_after", None);
    let wf = m_wet_after.map(|m| (m - m_dry) / ws * 100.0);
    let e_i = (h0 - hs) / hs;
    let e_f = rows_out[rows_out.len() - 1].e;
    let rho_f = match wf {
        Some(wf) => Some(dv(gs, 1.0 + e_f)? * (1.0 + wf / 100.0)),
        None => None,
    };
    let mut values = vec![
        item("Swell", rf(swell, 3), "%"),
        item("Swell pressure", rv(sp, 1), "kPa"),
        item("Height before wetting h1", rf(h1, 3), "mm"),
        item("Height after wetting h2", rf(h2, 3), "mm"),
        item("Height of solids Hs", rf(hs, 4), "mm"),
        item("Initial void ratio e0", rf(e_i, 4), ""),
        item("Initial water content", rv(wi, 2), "%"),
        item("Final water content", rv(wf, 2), "%"),
        item("Initial bulk density", rv(rho_i, 3), "g/cm³"),
        item("Initial dry density", rf(gs / (1.0 + e_i), 3), "g/cm³"),
        item("Final bulk density", rv(rho_f, 3), "g/cm³"),
    ];
    if let Some(wi) = wi {
        values.push(item(
            "Initial degree of saturation",
            rf(py::min2(wi * gs / e_i, 100.0), 1),
            "%",
        ));
    }
    let phase_name = |phase: &str| -> String {
        match phase {
            "seating" => "Seating",
            "load" => "Loading",
            "before_wetting" => "Before wetting",
            "after_wetting" => "After wetting",
            "unload" => "Unloading",
            other => other,
        }
        .to_string()
    };
    let tbl = table(
        "Load steps",
        &[
            "Stress (kPa)",
            "Step",
            "Dial (mm)",
            "Height (mm)",
            "Strain (%)",
            "Void ratio e",
        ],
        rows_out
            .iter()
            .map(|r| {
                vec![
                    cell(r.p),
                    s(phase_name(&r.phase)),
                    cell(r.dial),
                    rf(r.h, 3),
                    rf(r.strain, 3),
                    rf(r.e, 4),
                ]
            })
            .collect(),
        None,
        None,
    );
    let pre_pts: Vec<(f64, f64)> = rows_out[..after_i]
        .iter()
        .filter(|r| r.p > 0.0)
        .map(|r| (r.p, r.e))
        .collect();
    let post_pts: Vec<(f64, f64)> = rows_out[after_i..]
        .iter()
        .filter(|r| r.p > 0.0)
        .map(|r| (r.p, r.e))
        .collect();
    let mut sers = vec![
        series_xy("Before wetting", &pre_pts, "both", false),
        series_xy("After wetting", &post_pts, "both", false),
        series_xy(
            "Wetting",
            &[(before.p, before.e), (after.p, after.e)],
            "line",
            true,
        ),
    ];
    if let Some(sp) = sp {
        sers.push(series_xy(
            "Swell pressure",
            &[(before.p, before.e), (sp, before.e)],
            "line",
            true,
        ));
    }
    let mut charts = vec![chart(
        "Void ratio versus stress",
        axis("Vertical stress (kPa)", true, false),
        axis("Void ratio e", false, false),
        sers,
    )];
    let mut tpts: Vec<(f64, f64)> = rows(data, "time_readings")
        .iter()
        .filter_map(|r| match (num(r.get("t_min")), num(r.get("dial"))) {
            (Some(t), Some(d)) if t > 0.0 => Some((t, d)),
            _ => None,
        })
        .collect();
    tpts.sort_by(py::cmp_pair);
    if !tpts.is_empty() {
        let reference = before.dial;
        let pts = tpts
            .iter()
            .map(|(t, d)| Ok((*t, dv(reference - d, h1)? * 100.0)))
            .collect::<CalcResult<Vec<(f64, f64)>>>()?;
        charts.push(chart(
            "Swell versus time",
            axis("Time (min)", true, false),
            axis("Swell (%)", false, false),
            vec![series_xy("Swell", &pts, "both", false)],
        ));
    }
    Ok(Calc {
        summary: vec![
            item("Swell", rf(swell, 2), "%"),
            item("Swell pressure", rv(sp, 1), "kPa"),
        ],
        values,
        tables: vec![tbl],
        charts,
        notes,
        method: "ASTM D4546 method C one-dimensional swell".into(),
        lab: Some(lab_map(vec![
            ("swell", rf(swell, 3)),
            ("swell_pressure", rv(sp, 1)),
        ])),
    }
    .to_value())
}
