//! 05.04 water content and density, 05.05 specific gravity, 05.06 grain size, 05.07 Atterberg limits.

use super::py::{self, dv, fail, fget, log10, pw, sqrt};
use super::*;
use crate::calcbase::{
    axis, chart, int, item, linear_fit, num, py_sum, rnd, s, series_xy, table, Calc, Item,
};

/// The `lab` object of a result from (key, value) pairs.
pub(crate) fn lab_map(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

// --------------------------------------------------------------------------- 05.04 water content and density

struct MoistureRow {
    id: Value,
    w: f64,
    rho_m: Option<f64>,
    rho_d: Option<f64>,
}

/// 05.04 Water content (ASTM D2216) and density from the ring volume.
pub fn moisture(data: &Data) -> CalcResult<Value> {
    let mut rows_out: Vec<MoistureRow> = Vec::new();
    for row in rows(data, "specimens") {
        if num(row.get("m_wet")).is_none() && num(row.get("m_dry")).is_none() {
            continue;
        }
        let Some(w) = row_w(row, "")? else {
            return fail("Enter the wet and the dry mass of each specimen");
        };
        let tare = py::f_or(num(row.get("m_tare")), 0.0);
        let vol = num(row.get("volume"));
        let (mut rho_m, mut rho_d) = (None, None);
        if let Some(vol) = vol {
            if vol <= 0.0 {
                return fail("The ring volume must be greater than zero");
            }
            rho_m = Some((fget(row, "m_wet")? - tare) / vol);
            rho_d = Some((fget(row, "m_dry")? - tare) / vol);
        }
        rows_out.push(MoistureRow {
            id: py::v_or(row.get("ring_no"), s("")),
            w,
            rho_m,
            rho_d,
        });
    }
    if rows_out.is_empty() {
        return fail("Enter at least one specimen");
    }
    let Some(w_avg) = mean(&rows_out.iter().map(|r| Some(r.w)).collect::<Vec<_>>()) else {
        return fail(py::NOT_CALCULABLE);
    };
    let rho_m_avg = mean(&rows_out.iter().map(|r| r.rho_m).collect::<Vec<_>>());
    let rho_d_avg = mean(&rows_out.iter().map(|r| r.rho_d).collect::<Vec<_>>());
    let g_bulk = rho_m_avg.map(|v| v * GAMMA_W);
    let g_dry = rho_d_avg.map(|v| v * GAMMA_W);
    let mut values = vec![item("Water content w", rf(w_avg, 2), "%")];
    if rho_m_avg.is_some() && rho_d_avg.is_some() {
        values.extend([
            item("Bulk density ρ", rv(rho_m_avg, 3), "g/cm³"),
            item("Dry density ρd", rv(rho_d_avg, 3), "g/cm³"),
            item("Bulk unit weight γ", rv(g_bulk, 2), "kN/m³"),
            item("Dry unit weight γd", rv(g_dry, 2), "kN/m³"),
        ]);
    }
    let gs = opt_num(data, "gs", None);
    let mut notes =
        vec!["Water content is the mass of water divided by the mass of dry soil.".to_string()];
    if let (Some(gs), Some(rd_avg)) = (gs, rho_d_avg) {
        if rd_avg != 0.0 {
            let e = gs / rd_avg - 1.0;
            if e > 0.0 {
                values.extend([
                    item("Void ratio e", rf(e, 3), ""),
                    item("Porosity n", rf(e / (1.0 + e) * 100.0, 1), "%"),
                    item(
                        "Degree of saturation Sr",
                        rf(py::min2(w_avg * gs / e, 100.0), 1),
                        "%",
                    ),
                ]);
            }
        }
    }
    if rows_out.len() > 1 {
        let ws: Vec<f64> = rows_out.iter().map(|r| r.w).collect();
        let spread = py::fmax(&ws).unwrap_or(0.0) - py::fmin(&ws).unwrap_or(0.0);
        if spread > 0.1 * w_avg {
            notes.push("The specimens differ by more than 10 % of the mean water content; check the readings.".into());
        }
    }
    let tbl = table(
        "Specimens",
        &[
            "Ring / container",
            "Water content w (%)",
            "Bulk density ρ (g/cm³)",
            "Dry density ρd (g/cm³)",
        ],
        rows_out
            .iter()
            .map(|r| vec![r.id.clone(), rf(r.w, 2), rv(r.rho_m, 3), rv(r.rho_d, 3)])
            .collect(),
        None,
        None,
    );
    Ok(Calc {
        summary: vec![
            item("w", rf(w_avg, 2), "%"),
            item("γ", rv(g_bulk, 2), "kN/m³"),
            item("γd", rv(g_dry, 2), "kN/m³"),
        ],
        values,
        tables: vec![tbl],
        charts: vec![],
        notes,
        method: "ASTM D2216 oven drying; density from ring volume".into(),
        lab: Some(lab_map(vec![
            ("w", rf(w_avg, 2)),
            ("gamma_bulk", rv(g_bulk, 2)),
            ("gamma_dry", rv(g_dry, 2)),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.05 specific gravity

/// 05.05 Specific gravity of soil solids with the water pycnometer (ASTM D854), at 20 °C.
pub fn specific_gravity(data: &Data) -> CalcResult<Value> {
    let rho20 = WATER_DENSITY[5];
    let mut tables: Vec<Value> = Vec::new();
    let mut values: Vec<Item> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // Pycnometer calibration: volume of each pycnometer from its mass filled with water.
    let mut vp: Vec<(String, Vec<f64>)> = Vec::new();
    let mut cal_rows: Vec<Vec<Value>> = Vec::new();
    for row in rows(data, "calibration") {
        let (t, mp, mpw) = (
            num(row.get("temp")),
            num(row.get("m_p")),
            num(row.get("m_pw")),
        );
        let (Some(t), Some(mp), Some(mpw)) = (t, mp, mpw) else {
            continue;
        };
        if mpw <= mp {
            return fail(
                "The pycnometer filled with water must weigh more than the empty pycnometer",
            );
        }
        let v = (mpw - mp) / water_density(t)?;
        let key = py::py_str(&py::v_or(row.get("pycnometer_no"), s("")));
        match vp.iter_mut().find(|(k, _)| *k == key) {
            Some((_, vols)) => vols.push(v),
            None => vp.push((key.clone(), vec![v])),
        }
        cal_rows.push(vec![s(key), cell(t), cell(mp), cell(mpw), rf(v, 3)]);
    }
    if !cal_rows.is_empty() {
        tables.push(table(
            "Pycnometer calibration",
            &[
                "Pycnometer",
                "Temperature (°C)",
                "Pycnometer (g)",
                "Pycnometer + water (g)",
                "Volume Vp (mL)",
            ],
            cal_rows,
            None,
            None,
        ));
        // Scatter of the calibrated volume per pycnometer (sample standard deviation); the worst one is reported.
        let mut sds: Vec<f64> = Vec::new();
        for (_, vols) in &vp {
            if vols.len() >= 2 {
                let m = py_sum(vols) / vols.len() as f64;
                let sq = vols
                    .iter()
                    .map(|v| pw(v - m, 2.0))
                    .collect::<CalcResult<Vec<f64>>>()?;
                sds.push(sqrt(py_sum(&sq) / (vols.len() - 1) as f64)?);
            }
        }
        if let Some(worst) = py::fmax(&sds) {
            values.push(item("Standard deviation of Vp", rf(worst, 4), "mL"));
            if worst >= 0.05 {
                notes.push("The calibration volumes scatter by 0.05 mL or more; repeat the calibration or replace the pycnometer.".into());
            }
        }
    }
    let mut det_rows: Vec<Vec<Value>> = Vec::new();
    let mut g20s: Vec<f64> = Vec::new();
    for row in rows(data, "determinations") {
        let (t, mps, mp) = (
            num(row.get("temp")),
            num(row.get("m_ps")),
            num(row.get("m_p")),
        );
        let (mpw, mpws) = (num(row.get("m_pw")), num(row.get("m_pws")));
        if mps.is_none() && mpws.is_none() {
            continue;
        }
        let Some(t) = t else {
            return fail("Temperature is required");
        };
        let (Some(mps), Some(mp), Some(mpws)) = (mps, mp, mpws) else {
            return fail(
                "Enter the pycnometer, pycnometer + soil and pycnometer + water + soil masses",
            );
        };
        let rho_t = water_density(t)?;
        let key = py::py_str(&py::v_or(row.get("pycnometer_no"), s("")));
        let mpw = match mpw {
            Some(v) => v,
            None => {
                // ASTM D854: mass of the pycnometer filled with water at the test temperature from its calibrated volume.
                let Some((_, vols)) = vp.iter().find(|(k, _)| *k == key) else {
                    return fail(
                        "Pycnometer + water is required (or a calibration of that pycnometer)",
                    );
                };
                mp + py_sum(vols) / vols.len() as f64 * rho_t
            }
        };
        let ms = mps - mp;
        if ms <= 0.0 {
            return fail("The pycnometer with dry soil must weigh more than the empty pycnometer");
        }
        let vs = (mpw - (mpws - ms)) / rho_t;
        if vs <= 0.0 {
            return fail("The masses give no soil volume; check the readings");
        }
        let gt = ms / vs / rho_t;
        let g20 = gt * rho_t / rho20;
        g20s.push(g20);
        det_rows.push(vec![
            s(key),
            cell(t),
            rf(ms, 3),
            rf(vs, 3),
            rf(gt, 4),
            rf(g20, 4),
        ]);
    }
    if g20s.is_empty() {
        return fail("Enter at least one determination");
    }
    let gs = py_sum(&g20s) / g20s.len() as f64;
    if g20s.len() > 1 && py::fmax(&g20s).unwrap_or(0.0) - py::fmin(&g20s).unwrap_or(0.0) > 0.02 {
        notes.push("The determinations differ by more than 0.02; repeat the test.".into());
    }
    notes.push("Gs is reported at 20 °C: G20 = K · Gt with K = ρw(T) / ρw(20 °C).".into());
    tables.insert(
        0,
        table(
            "Determinations",
            &[
                "Pycnometer",
                "Temperature (°C)",
                "Dry soil Ms (g)",
                "Soil volume Vs (cm³)",
                "Gt",
                "G20",
            ],
            det_rows,
            None,
            None,
        ),
    );
    values.insert(0, item("Specific gravity Gs (20 °C)", rf(gs, 3), ""));
    Ok(Calc {
        summary: vec![item("Gs", rf(gs, 3), "")],
        values,
        tables,
        charts: vec![],
        notes,
        method: "ASTM D854 water pycnometer".into(),
        lab: Some(lab_map(vec![("gs", rf(gs, 3))])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.06 grain size

/// % finer than d on a curve of (size mm, % finer) sorted by increasing size (log interpolation).
fn finer_at(curve: &[(f64, f64)], d: f64) -> CalcResult<Option<f64>> {
    let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
        return Ok(None);
    };
    if d >= last.0 {
        return Ok(if d == last.0 {
            Some(last.1)
        } else if last.1 >= 99.999 {
            Some(100.0)
        } else {
            None
        });
    }
    if d < first.0 {
        return Ok(if first.1 <= 0.0 { Some(0.0) } else { None });
    }
    for pair in curve.windows(2) {
        let ((d0, p0), (d1, p1)) = (pair[0], pair[1]);
        if d0 <= d && d <= d1 {
            if d1 == d0 {
                return Ok(Some(p1));
            }
            let num_ = log10(d)? - log10(d0)?;
            let den = log10(d1)? - log10(d0)?;
            let f = dv(num_, den)?;
            return Ok(Some(p0 + f * (p1 - p0)));
        }
    }
    Ok(None)
}

/// Particle size at which pct % is finer (Dxx), log interpolation; `None` outside the curve.
fn size_at(curve: &[(f64, f64)], pct: f64) -> CalcResult<Option<f64>> {
    for pair in curve.windows(2) {
        let ((d0, p0), (d1, p1)) = (pair[0], pair[1]);
        if p0 <= pct && pct <= p1 && p1 > p0 {
            let f = (pct - p0) / (p1 - p0);
            let l0 = log10(d0)?;
            let l1 = log10(d1)?;
            let l0b = log10(d0)?;
            return Ok(Some(pw(10.0, l0 + f * (l1 - l0b))?));
        }
    }
    Ok(None)
}

/// Sort rows by a float key computed with Python's `float()` (stable, in list order).
pub(crate) fn sort_rows_by<'a>(
    rows_in: Vec<&'a Row>,
    key: &str,
    descending: bool,
) -> CalcResult<Vec<&'a Row>> {
    let mut keyed: Vec<(f64, &Row)> = Vec::with_capacity(rows_in.len());
    for r in rows_in {
        let k = fget(r, key)?;
        keyed.push((if descending { -k } else { k }, r));
    }
    keyed.sort_by(|a, b| py::cmp_f(a.0, b.0));
    Ok(keyed.into_iter().map(|(_, r)| r).collect())
}

/// 05.06 Sieve analysis (ASTM D6913) and hydrometer (ASTM D422 / D7928) with the USCS symbol.
pub fn grain_size(data: &Data) -> CalcResult<Value> {
    let sieves_in: Vec<&Row> = rows(data, "sieves")
        .into_iter()
        .filter(|r| num(r.get("opening")).is_some() && num(r.get("retained")).is_some())
        .collect();
    let sieves = sort_rows_by(sieves_in, "opening", true)?;
    let hydro: Vec<&Row> = rows(data, "hydrometer")
        .into_iter()
        .filter(|r| num(r.get("t_min")).is_some() && num(r.get("reading")).is_some())
        .collect();
    if sieves.is_empty() && hydro.is_empty() {
        return fail("Enter at least one sieve or hydrometer reading");
    }
    let hydro_given = !hydro.is_empty();
    let split = py::py_float(Some(&s(choice(data, "split_sieve", "2.00"))))?;
    let m_total = opt_num(data, "m_dry_total", None);
    let m_fine = opt_num(data, "m_hydro", None);
    let mut notes: Vec<String> = Vec::new();
    let mut sieve_rows: Vec<Vec<Value>> = Vec::new();
    let mut sieve_pts: Vec<(f64, f64)> = Vec::new();
    let mut p_split = 100.0;
    if !sieves.is_empty() {
        let m_total = match m_total {
            Some(m) if m > 0.0 => m,
            _ => return fail("Dry mass of the whole sample is required"),
        };
        let mut cum = 0.0;
        let mut cum_fine = 0.0;
        for r in &sieves {
            let size = fget(r, "opening")?;
            let ret = fget(r, "retained")?;
            let cum_shown;
            let mut passing;
            if size >= split - 1e-9 || !py::ftruthy(m_fine) {
                // Coarse sieves (or every sieve when there is no separate fine specimen): whole sample.
                cum += ret;
                passing = 100.0 - cum / m_total * 100.0;
                if size >= split - 1e-9 {
                    p_split = passing;
                }
                cum_shown = cum;
            } else {
                // Fine sieves on the washed fine specimen; scaled by the percentage passing the split sieve.
                let m_fine = m_fine.unwrap_or(1.0);
                cum_fine += ret;
                passing = (100.0 - cum_fine / m_fine * 100.0) * p_split / 100.0;
                cum_shown = cum_fine;
            }
            if passing < -0.01 {
                return fail("The retained masses exceed the dry mass of the sample");
            }
            passing = py::max2(passing, 0.0);
            sieve_pts.push((size, passing));
            sieve_rows.push(vec![
                py::v_or(r.get("sieve"), s("")),
                cell(size),
                cell(ret),
                rf(cum_shown, 2),
                rf(100.0 - passing, 2),
                rf(passing, 2),
            ]);
        }
    }
    // Hydrometer.
    let mut hydro_rows: Vec<Vec<Value>> = Vec::new();
    let mut hydro_pts: Vec<(f64, f64)> = Vec::new();
    let gs_opt = opt_num(data, "gs", None);
    if !hydro.is_empty() {
        let gs = match gs_opt {
            Some(g) if g > 1.0 => g,
            _ => return fail("Specific gravity Gs is required for the hydrometer analysis"),
        };
        let w_h = if py::ftruthy(m_fine) { m_fine } else { m_total };
        let w_h = match w_h {
            Some(w) if w != 0.0 && w > 0.0 => w,
            _ => return fail("Dry mass of the hydrometer specimen is required"),
        };
        let kind = choice(data, "hydrometer_type", "151H");
        let mode = choice(data, "hydro_method", "astm");
        let zero = py::f_or(opt_num(data, "zero_corr", Some(0.0)), 0.0);
        let meniscus = match opt_num(data, "meniscus", None) {
            Some(m) => m,
            None => {
                if mode != "template" {
                    notes.push("Meniscus correction not entered; the typical value is used (0.0005 for 151H, 1 g/L for 152H).".into());
                }
                if kind == "152H" {
                    1.0
                } else {
                    0.0005
                }
            }
        };
        if mode == "template" {
            notes.push("Template method: percent finer from the reading, effective depth from the temperature-corrected reading, viscosity at 27 °C.".into());
        } else {
            notes.push("ASTM D422: percent finer from the reading less the composite correction plus the temperature correction; effective depth from the reading plus the meniscus correction (L = 16.295 − 264.5 (R − 1) for 151H, 16.295 − 0.164 R for 152H); viscosity at the test temperature.".into());
        }
        for r in sort_rows_by(hydro, "t_min", false)? {
            let t = fget(r, "t_min")?;
            if t <= 0.0 {
                continue;
            }
            let raw = fget(r, "reading")?;
            let reading = raw - zero;
            let k = py::f_or(num(r.get("k")), 0.0);
            let corrected = reading + k;
            let temp = num(r.get("temp"));
            let (eta, rho_w, r_pct, depth);
            if mode == "template" {
                eta = 0.00855;
                rho_w = 0.9968;
                r_pct = reading;
                let r_depth = corrected;
                depth = if kind == "152H" {
                    16.3 - 0.164 * r_depth
                } else {
                    281.29 - 265.0 * r_depth
                };
            } else {
                let Some(temp) = temp else {
                    return fail("Temperature is required for each hydrometer reading");
                };
                eta = water_viscosity(temp)?;
                rho_w = water_density(temp)?;
                r_pct = corrected;
                // The effective depth depends on where the hydrometer floats, not on the dispersant:
                // it uses the reading at the true water level (top of the meniscus + Cm).
                let r_depth = raw + meniscus;
                depth = if kind == "152H" {
                    16.295 - 0.164 * r_depth
                } else {
                    16.295 - 264.5 * (r_depth - 1.0)
                };
            }
            let p_sub = if kind == "152H" {
                let a = 1.65 * gs / ((gs - 1.0) * 2.65);
                r_pct * a / w_h * 100.0
            } else {
                gs / (gs - 1.0) * 100000.0 / w_h * (r_pct - 1.0)
            };
            if depth <= 0.0 {
                return fail("A hydrometer reading is outside the range of the hydrometer");
            }
            let kk = sqrt(dv(30.0 * eta, 980.7 * (gs - rho_w))?)?;
            let d = kk * sqrt(depth / t)?;
            let p_total = py::max2(0.0, p_sub * p_split / 100.0);
            hydro_pts.push((d, p_total));
            hydro_rows.push(vec![
                cell(t),
                cell_opt(temp),
                rf(raw, 4),
                rf(corrected, 4),
                rf(depth, 3),
                rf(kk, 5),
                rf(d, 5),
                rf(p_total, 2),
            ]);
        }
    }
    let mut curve: Vec<(f64, f64)> = sieve_pts.iter().chain(hydro_pts.iter()).copied().collect();
    curve.sort_by(py::cmp_pair);
    // Fractions (ASTM D2487 sizes): gravel > 4.75 mm, sand 4.75–0.075 mm, silt 0.075–0.002 mm, clay < 0.002 mm.
    let f475 = finer_at(&curve, 4.75)?;
    let f075 = finer_at(&curve, 0.075)?;
    let f002 = finer_at(&curve, 0.002)?;
    let gravel = f475.map(|f| 100.0 - f);
    let sand = match (f475, f075) {
        (Some(a), Some(b)) => Some(a - b),
        _ => None,
    };
    let clay = f002;
    let silt = match (f075, f002) {
        (Some(a), Some(b)) => Some(a - b),
        _ => None,
    };
    if f075.is_some() && f002.is_none() && !hydro_pts.is_empty() {
        notes.push(
            "The hydrometer readings do not reach 0.002 mm; the clay fraction is not determined."
                .into(),
        );
    }
    let d10 = size_at(&curve, 10.0)?;
    let d30 = size_at(&curve, 30.0)?;
    let d60 = size_at(&curve, 60.0)?;
    let cu = match (d10, d60) {
        (Some(a), Some(b)) if a != 0.0 && b != 0.0 => Some(b / a),
        _ => None,
    };
    let cc = match (d10, d30, d60) {
        (Some(a), Some(b), Some(c)) if a != 0.0 && b != 0.0 && c != 0.0 => {
            Some(dv(pw(b, 2.0)?, a * c)?)
        }
        _ => None,
    };
    let (ll, pi) = (opt_num(data, "ll", None), opt_num(data, "pi", None));
    let mut symbol = String::new();
    if let (Some(fines), Some(gravel), Some(sand)) = (f075, gravel, sand) {
        symbol = uscs_symbol(fines, sand, gravel, ll, pi, cu, cc);
    }
    let mut values = vec![
        item("Gravel", rv(gravel, 2), "%"),
        item("Sand", rv(sand, 2), "%"),
        item("Silt", rv(silt, 2), "%"),
        item("Clay", rv(clay, 2), "%"),
        item("Fines (passing 0.075 mm)", rv(f075, 2), "%"),
        item("D10", opt(rnd(d10, 3)), "mm"),
        item("D30", opt(rnd(d30, 3)), "mm"),
        item("D60", opt(rnd(d60, 3)), "mm"),
        item("Coefficient of uniformity Cu", rv(cu, 2), ""),
        item("Coefficient of curvature Cc", rv(cc, 2), ""),
    ];
    if !symbol.is_empty() {
        values.push(item("USCS group symbol", s(symbol.clone()), ""));
    } else if f075.is_some_and(|f| 5.0 <= f) && ll.is_none() {
        notes.push("Enter the liquid limit and plasticity index to classify the soil.".into());
    }
    let mut tables = Vec::new();
    if !sieve_rows.is_empty() {
        tables.push(table(
            "Sieve analysis",
            &[
                "Sieve",
                "Opening (mm)",
                "Mass retained (g)",
                "Cumulative retained (g)",
                "Retained (%)",
                "Passing (%)",
            ],
            sieve_rows,
            None,
            None,
        ));
    }
    if !hydro_rows.is_empty() {
        tables.push(table(
            "Hydrometer analysis",
            &[
                "Time (min)",
                "Temperature (°C)",
                "Reading R",
                "Corrected reading",
                "Effective depth L (cm)",
                "K",
                "Diameter D (mm)",
                "Finer than D (%)",
            ],
            hydro_rows,
            None,
            None,
        ));
    }
    let sizes: Vec<f64> = curve.iter().map(|p| p.0).collect();
    let top = py::fmax(&sizes).unwrap_or(100.0);
    let bottom = py::fmin(&sizes).unwrap_or(0.001);
    let mut sers = Vec::new();
    let mut sp = sieve_pts.clone();
    sp.sort_by(py::cmp_pair);
    let mut hp = hydro_pts.clone();
    hp.sort_by(py::cmp_pair);
    sers.push(series_xy("Sieve analysis", &sp, "both", false));
    sers.push(series_xy("Hydrometer", &hp, "both", false));
    for (name, size) in [
        ("Gravel / sand 4.75 mm", 4.75),
        ("Sand / silt 0.075 mm", 0.075),
        ("Silt / clay 0.002 mm", 0.002),
    ] {
        if bottom <= size && size <= top {
            sers.push(series_xy(name, &[(size, 0.0), (size, 100.0)], "line", true));
        }
    }
    let charts = vec![chart(
        "Grain size distribution",
        axis("Particle size (mm)", true, true),
        axis("Percent finer (%)", false, false),
        sers,
    )];
    let mut summary = vec![
        item("Gravel", rv(gravel, 2), "%"),
        item("Sand", rv(sand, 2), "%"),
        item("Fines", rv(f075, 2), "%"),
    ];
    if !symbol.is_empty() {
        summary.push(item("USCS", s(symbol.clone()), ""));
    }
    let method = if hydro_given {
        "ASTM D6913 sieve analysis; ASTM D422 / D7928 hydrometer"
    } else {
        "ASTM D6913 sieve analysis"
    };
    Ok(Calc {
        summary,
        values,
        tables,
        charts,
        notes,
        method: method.into(),
        lab: Some(lab_map(vec![
            ("gravel", rv(gravel, 2)),
            ("sand", rv(sand, 2)),
            ("silt", rv(silt, 2)),
            ("clay", rv(clay, 2)),
            ("fines", rv(f075, 2)),
            ("d10", opt(rnd(d10, 3))),
            ("d30", opt(rnd(d30, 3))),
            ("d60", opt(rnd(d60, 3))),
            ("cu", rv(cu, 2)),
            ("cc", rv(cc, 2)),
            (
                "uscs",
                if symbol.is_empty() {
                    Value::Null
                } else {
                    s(symbol)
                },
            ),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.07 Atterberg limits

fn plasticity_class(pi: f64) -> &'static str {
    if pi <= 0.0 {
        return "Non-plastic";
    }
    for (limit, name) in [
        (5.0, "Slightly plastic"),
        (10.0, "Low plasticity"),
        (20.0, "Medium plasticity"),
        (35.0, "High plasticity"),
    ] {
        if pi <= limit {
            return name;
        }
    }
    "Very high plasticity"
}

/// 05.07 Liquid limit from the flow curve, plastic limit and plasticity index (ASTM D4318).
pub fn atterberg(data: &Data) -> CalcResult<Value> {
    let mut trials: Vec<(f64, f64)> = Vec::new();
    for row in rows(data, "ll_trials") {
        let n = num(row.get("blows"));
        let w = row_w(row, "")?;
        let (Some(n), Some(w)) = (n, w) else {
            continue;
        };
        if n <= 0.0 {
            return fail("The number of blows must be greater than zero");
        }
        trials.push((n, w));
    }
    if trials.is_empty() {
        return fail("Enter at least one liquid limit trial");
    }
    let mut notes: Vec<String> = Vec::new();
    let mut fit: Option<(f64, f64, f64)> = None;
    let ll;
    if trials.len() == 1 {
        // One-point method (ASTM D4318 method B), valid for 20–30 blows.
        let (n, w) = trials[0];
        ll = w * pw(n / 25.0, 0.121)?;
        notes
            .push("One-point liquid limit (ASTM D4318 method B); valid for 20 to 30 blows.".into());
        if !(20.0..=30.0).contains(&n) {
            notes.push("The one-point method needs 20 to 30 blows; add more trials.".into());
        }
    } else {
        let xs = trials
            .iter()
            .map(|(n, _)| log10(*n))
            .collect::<CalcResult<Vec<f64>>>()?;
        let ws: Vec<f64> = trials.iter().map(|t| t.1).collect();
        let (a, b, r2) = linear_fit(&xs, &ws)?;
        ll = a + b * 25f64.log10();
        fit = Some((a, b, r2));
        if b >= 0.0 {
            notes.push(
                "The water content does not decrease with the number of blows; check the trials."
                    .into(),
            );
        }
    }
    let mut pl_ws: Vec<f64> = Vec::new();
    for r in rows(data, "pl_trials") {
        if let Some(w) = row_w(r, "")? {
            pl_ws.push(w);
        }
    }
    let non_plastic = py::truthy(data.get("non_plastic"));
    let mut pl = if non_plastic || pl_ws.is_empty() {
        None
    } else {
        Some(py_sum(&pl_ws) / pl_ws.len() as f64)
    };
    let mut pi: Option<f64> = None;
    if non_plastic {
        pi = Some(0.0);
    } else if let Some(p) = pl {
        let v = ll - p;
        pi = Some(v);
        if v < 0.0 {
            notes.push("The plastic limit is higher than the liquid limit; the soil is reported as non-plastic.".into());
            pi = Some(0.0);
            pl = None;
        }
    }
    let pl_shown: (Value, &str) = if pl.is_some() {
        (rv(pl, 2), "%")
    } else if pi == Some(0.0) {
        (s("NP"), "")
    } else {
        (Value::Null, "%")
    };
    let mut values = vec![
        item("Liquid limit LL", rf(ll, 2), "%"),
        item("Plastic limit PL", pl_shown.0.clone(), pl_shown.1),
        item("Plasticity index PI", rv(pi, 2), "%"),
    ];
    if let Some((_, b, _)) = fit {
        values.push(item("Flow index", rf(-b, 2), ""));
    }
    let mut symbol: Option<&str> = None;
    if let Some(p) = pi {
        values.push(item("Plasticity", s(plasticity_class(p)), ""));
        let sym = plasticity_symbol(ll, p);
        symbol = Some(sym);
        values.push(item("Plasticity chart", s(sym), ""));
        values.push(item(
            "A-line PI at this LL",
            rf(py::max2(a_line(ll), 0.0), 2),
            "%",
        ));
    }
    let wn = opt_num(data, "w_natural", None);
    if let (Some(wn), Some(p)) = (wn, pi) {
        if p != 0.0 {
            values.push(item(
                "Liquidity index LI",
                rf((wn - py::f_or(pl, 0.0)) / p, 2),
                "",
            ));
            values.push(item("Consistency index CI", rf((ll - wn) / p, 2), ""));
        }
    }
    let mut tbl_rows: Vec<Vec<Value>> = trials
        .iter()
        .enumerate()
        .map(|(i, (n, w))| vec![s("LL"), int(i as i64 + 1), cell(*n), rf(*w, 2)])
        .collect();
    tbl_rows.extend(
        pl_ws
            .iter()
            .enumerate()
            .map(|(i, w)| vec![s("PL"), int(i as i64 + 1), Value::Null, rf(*w, 2)]),
    );
    let tables = vec![table(
        "Trials",
        &["Test", "Trial", "Blows N", "Water content w (%)"],
        tbl_rows,
        None,
        None,
    )];
    let mut charts = Vec::new();
    let ns: Vec<f64> = trials.iter().map(|t| t.0).collect();
    let mut flow = vec![series_xy("Trials", &trials, "points", false)];
    if let Some((a, b, _)) = fit {
        let mut with_lo = ns.clone();
        with_lo.push(10.0);
        let mut with_hi = ns.clone();
        with_hi.push(50.0);
        let lo = py::fmin(&with_lo).unwrap_or(10.0);
        let hi = py::fmax(&with_hi).unwrap_or(50.0);
        let pts = [lo, 25.0, hi]
            .iter()
            .map(|x| Ok((*x, a + b * log10(*x)?)))
            .collect::<CalcResult<Vec<(f64, f64)>>>()?;
        flow.push(series_xy("Fitted line", &pts, "line", false));
    }
    flow.push(series_xy("LL at 25 blows", &[(25.0, ll)], "points", false));
    charts.push(chart(
        "Flow curve",
        axis("Number of blows N", true, false),
        axis("Water content w (%)", false, false),
        flow,
    ));
    if let Some(p) = pi {
        let top = py::max2(100.0, ll + 10.0);
        let u_end = py::min2(top, 74.7);
        charts.push(chart(
            "Plasticity chart",
            axis("Liquid limit LL (%)", false, false),
            axis("Plasticity index PI (%)", false, false),
            vec![
                series_xy("A-line", &[(25.5, 4.0), (top, a_line(top))], "line", false),
                series_xy(
                    "U-line",
                    &[(16.0, 7.2), (u_end, 0.9 * (u_end - 8.0))],
                    "line",
                    true,
                ),
                series_xy(
                    "CL-ML zone",
                    &[
                        (12.4, 4.0),
                        (25.5, 4.0),
                        (29.6, 7.0),
                        (15.8, 7.0),
                        (12.4, 4.0),
                    ],
                    "line",
                    true,
                ),
                series_xy("LL = 50", &[(50.0, 0.0), (50.0, 60.0)], "line", true),
                series_xy("Sample", &[(ll, p)], "points", false),
            ],
        ));
    }
    let mut summary = vec![
        item("LL", rf(ll, 2), "%"),
        item("PL", pl_shown.0, pl_shown.1),
        item("PI", rv(pi, 2), "%"),
    ];
    if let Some(sym) = symbol {
        summary.push(item("Chart", s(sym), ""));
    }
    Ok(Calc {
        summary,
        values,
        tables,
        charts,
        notes,
        method:
            "ASTM D4318 multipoint liquid limit (Casagrande cup) and plastic limit (thread rolling)"
                .into(),
        lab: Some(lab_map(vec![
            ("ll", rf(ll, 2)),
            ("pl", rv(pl, 2)),
            ("pi", rv(pi, 2)),
        ])),
    }
    .to_value())
}
