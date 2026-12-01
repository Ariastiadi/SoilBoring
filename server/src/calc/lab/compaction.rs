//! 05.08 compaction (Proctor) and 05.09 laboratory CBR.

use super::basic::{lab_map, sort_rows_by};
use super::py::{self, dv, fail, fget};
use super::*;
use crate::calcbase::{
    axis, chart, int, interpolate, item, num, py_sum, s, series_xy, table, Calc,
};

/// Piston stress (MPa) at 2.54 and 5.08 mm: 1000 and 1500 psi on the 3 in² piston.
pub const STD_STRESS: [(f64, f64); 2] = [(2.54, 6.894757), (5.08, 10.342136)];

/// (w %, ρm, ρd) per compaction point, sorted.
fn proctor_points(rows_in: &[&Row], volume: Option<f64>) -> CalcResult<Vec<(f64, f64, f64)>> {
    let mut out = Vec::new();
    for row in rows_in {
        let (ms, mm) = (num(row.get("m_mold_soil")), num(row.get("m_mold")));
        let (Some(ms), Some(mm)) = (ms, mm) else {
            continue;
        };
        let v = py::f_or_opt(num(row.get("volume")), volume);
        let v = match v {
            Some(v) if v != 0.0 && v > 0.0 => v,
            _ => return fail("Mold volume is required"),
        };
        let w1 = row_w(row, "")?;
        let w2 = row_w(row, "_2")?;
        let ws: Vec<f64> = [w1, w2].into_iter().flatten().collect();
        if ws.is_empty() {
            return fail("Enter the water content of each compaction point");
        }
        let w = py_sum(&ws) / ws.len() as f64;
        let rho_m = (ms - mm) / v;
        if rho_m <= 0.0 {
            return fail("The mold with soil must weigh more than the empty mold");
        }
        out.push((w, rho_m, dv(rho_m, 1.0 + w / 100.0)?));
    }
    out.sort_by(|a, b| {
        py::cmp_f(a.0, b.0)
            .then(py::cmp_f(a.1, b.1))
            .then(py::cmp_f(a.2, b.2))
    });
    Ok(out)
}

struct Peak {
    omc: f64,
    mdd: f64,
    curve: Vec<(f64, f64)>,
    reached: bool,
}

/// Maximum dry density and optimum water content from the compaction points.
fn peak(points: &[(f64, f64, f64)], how: &str) -> CalcResult<Peak> {
    let ws: Vec<f64> = points.iter().map(|p| p.0).collect();
    let ds: Vec<f64> = points.iter().map(|p| p.2).collect();
    if points.len() < 3 {
        return fail("At least three compaction points are needed");
    }
    if py::fmax(&ws).unwrap_or(0.0) - py::fmin(&ws).unwrap_or(0.0) <= 0.0 {
        return fail("The compaction points must have different water contents");
    }
    let i_max = py::argmax(&ds).unwrap_or(0);
    let reached = 0 < i_max && i_max < points.len() - 1;
    let n = points.len();
    if how == "poly" {
        let f = polyfit(&ws, &ds, if n >= 5 { 3 } else { 2 })?;
        let (w0, wl) = (ws[0], ws[n - 1]);
        let grid: Vec<f64> = (0..=1000)
            .map(|i| w0 + (wl - w0) * i as f64 / 1000.0)
            .collect();
        let vals = grid
            .iter()
            .map(|w| f.eval(*w))
            .collect::<CalcResult<Vec<f64>>>()?;
        let j = py::argmax(&vals).unwrap_or(0);
        if 0 < j && j < grid.len() - 1 {
            let mut curve = grid
                .iter()
                .step_by(20)
                .map(|w| Ok((*w, f.eval(*w)?)))
                .collect::<CalcResult<Vec<(f64, f64)>>>()?;
            curve.push((grid[1000], vals[1000]));
            return Ok(Peak {
                omc: grid[j],
                mdd: vals[j],
                curve,
                reached,
            });
        }
    }
    // Parabola through the highest point and its neighbours.
    let i = i_max.max(1).min(n - 2);
    let f2 = polyfit(&ws[i - 1..i + 2], &ds[i - 1..i + 2], 2)?;
    let (lo, hi) = (ws[i - 1], ws[i + 1]);
    let grid: Vec<f64> = (0..=500)
        .map(|k| lo + (hi - lo) * k as f64 / 500.0)
        .collect();
    let vals = grid
        .iter()
        .map(|w| f2.eval(*w))
        .collect::<CalcResult<Vec<f64>>>()?;
    let j = py::argmax(&vals).unwrap_or(0);
    let mut curve = grid
        .iter()
        .step_by(25)
        .map(|w| Ok((*w, f2.eval(*w)?)))
        .collect::<CalcResult<Vec<(f64, f64)>>>()?;
    curve.push((grid[500], vals[500]));
    Ok(Peak {
        omc: grid[j],
        mdd: vals[j],
        curve,
        reached,
    })
}

struct Proctor {
    mdd: f64,
    omc: f64,
    chart: Value,
    table: Value,
    notes: Vec<String>,
}

fn proctor(data: &Data, rows_key: &str, volume_key: &str) -> CalcResult<Option<Proctor>> {
    let rows_in = rows(data, rows_key);
    if rows_in.is_empty() {
        return Ok(None);
    }
    let points = proctor_points(&rows_in, opt_num(data, volume_key, None))?;
    if points.is_empty() {
        return Ok(None);
    }
    let pk = peak(&points, &choice(data, "curve_fit", "poly"))?;
    let mut notes = Vec::new();
    if !pk.reached {
        notes.push("The highest dry density is at the end of the test points; add points on the other side of the optimum.".to_string());
    }
    let (mut mdd, mut omc) = (pk.mdd, pk.omc);
    let manual_mdd = opt_num(data, "mdd_manual", None);
    let manual_omc = opt_num(data, "omc_manual", None);
    if manual_mdd.is_some() || manual_omc.is_some() {
        notes.push("Maximum dry density and optimum water content were entered manually.".into());
        mdd = manual_mdd.unwrap_or(mdd);
        omc = manual_omc.unwrap_or(omc);
    }
    let gs = opt_num(data, "gs", None);
    let ws: Vec<f64> = points.iter().map(|p| p.0).collect();
    let mut zav: Vec<(f64, f64)> = Vec::new();
    if let Some(gs) = gs.filter(|g| *g > 1.0) {
        let lo = py::fmin(&ws).unwrap_or(0.0) - 1.0;
        let hi = py::fmax(&ws).unwrap_or(0.0) + 1.0;
        for k in 0..=20 {
            let w = lo + (hi - lo) * k as f64 / 20.0;
            zav.push((w, dv(gs, 1.0 + gs * w / 100.0)?));
        }
    }
    let ds: Vec<f64> = points.iter().map(|p| p.2).collect();
    let d_min = py::fmin(&ds).unwrap_or(0.0);
    let w_min = py::fmin(&ws).unwrap_or(0.0);
    let pts: Vec<(f64, f64)> = points.iter().map(|p| (p.0, p.2)).collect();
    let ch = chart(
        "Compaction curve",
        axis("Water content w (%)", false, false),
        axis("Dry density ρd (g/cm³)", false, false),
        vec![
            series_xy("Test points", &pts, "points", false),
            series_xy("Fitted curve", &pk.curve, "line", false),
            series_xy("Zero air voids (Sr = 100 %)", &zav, "line", true),
            series_xy(
                "OMC / MDD",
                &[(omc, d_min), (omc, mdd), (w_min, mdd)],
                "line",
                true,
            ),
        ],
    );
    let mut table_rows = Vec::new();
    for (i, (w, rm, rdd)) in points.iter().enumerate() {
        let zav_cell = match gs {
            Some(g) if g != 0.0 && g > 1.0 => rf(dv(g, 1.0 + g * w / 100.0)?, 3),
            _ => Value::Null,
        };
        table_rows.push(vec![
            int(i as i64 + 1),
            rf(*w, 2),
            rf(*rm, 3),
            rf(*rdd, 3),
            zav_cell,
        ]);
    }
    let tbl = table(
        "Compaction points",
        &[
            "Point",
            "Water content w (%)",
            "Bulk density ρ (g/cm³)",
            "Dry density ρd (g/cm³)",
            "Zero air voids ρd (g/cm³)",
        ],
        table_rows,
        None,
        None,
    );
    Ok(Some(Proctor {
        mdd,
        omc,
        chart: ch,
        table: tbl,
        notes,
    }))
}

/// 05.08 Proctor compaction curve with maximum dry density and optimum water content.
pub fn compaction(data: &Data) -> CalcResult<Value> {
    let Some(out) = proctor(data, "points", "mold_volume")? else {
        return fail("Enter at least three compaction points");
    };
    let (mdd, omc) = (out.mdd, out.omc);
    let values = vec![
        item("Maximum dry density MDD", rf(mdd, 3), "g/cm³"),
        item("Optimum water content OMC", rf(omc, 2), "%"),
        item("95 % of MDD", rf(0.95 * mdd, 3), "g/cm³"),
        item("Maximum dry unit weight", rf(mdd * GAMMA_W, 2), "kN/m³"),
    ];
    let mut notes = out.notes;
    notes.push(if choice(data, "curve_fit", "poly") == "poly" {
        "MDD and OMC from a polynomial fit through the points (cubic for five or more points)."
            .into()
    } else {
        "MDD and OMC from a parabola through the highest point and its neighbours.".into()
    });
    let std = if choice(data, "method", "standard") == "modified" {
        "ASTM D1557 modified Proctor"
    } else {
        "ASTM D698 standard Proctor"
    };
    Ok(Calc {
        summary: vec![
            item("MDD", rf(mdd, 3), "g/cm³"),
            item("OMC", rf(omc, 2), "%"),
        ],
        values,
        tables: vec![out.table],
        charts: vec![out.chart],
        notes,
        method: std.into(),
        lab: Some(lab_map(vec![("mdd", rf(mdd, 3)), ("omc", rf(omc, 2))])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.09 CBR

/// Penetration (mm) where the tangent at the steepest part of an initially concave-up curve meets zero load.
fn origin_shift(pts: &[(f64, f64)]) -> f64 {
    let early: Vec<(f64, f64)> = pts.iter().copied().filter(|p| p.0 <= 7.62 + 1e-9).collect();
    if early.len() < 3 {
        return 0.0;
    }
    let slopes: Vec<f64> = (0..early.len() - 1)
        .filter(|&i| early[i + 1].0 > early[i].0)
        .map(|i| (early[i + 1].1 - early[i].1) / (early[i + 1].0 - early[i].0))
        .collect();
    let Some(i) = py::argmax(&slopes) else {
        return 0.0;
    };
    // Only a clearly concave-up start is corrected (steepest slope more than 10 % above the first one).
    if i == 0 || slopes[i] <= 1.1 * py::max2(slopes[0], 0.0) {
        return 0.0;
    }
    let (x0, y0) = early[i];
    py::max2(0.0, x0 - y0 / slopes[i])
}

struct CbrSpecimen {
    n: usize,
    blows: Option<f64>,
    w: Option<f64>,
    rho_d: Option<f64>,
    c1: f64,
    c2: Option<f64>,
    cbr: f64,
    shift: f64,
    swell: Option<f64>,
    higher2: bool,
}

/// 05.09 Laboratory CBR (ASTM D1883) with swell and the design CBR at the target density.
pub fn cbr_lab(data: &Data) -> CalcResult<Value> {
    let newton = ring_newton(data, Some(3.38), "lbf")?;
    let area = py::f_or(opt_num(data, "piston_area", Some(19.3548)), 19.3548) * 100.0; // mm²
    let pen_mm = if choice(data, "pen_unit", "in") == "in" {
        IN_MM
    } else {
        1.0
    };
    let rule = choice(data, "cbr_rule", "astm");
    let soaked = choice(data, "soaked", "soaked") == "soaked";
    let height = py::f_or(opt_num(data, "height", Some(116.43)), 116.43);
    let swell_factor = py::f_or(opt_num(data, "swell_factor", Some(0.0254)), 0.0254);
    let specimens: Vec<&Row> = rows(data, "specimens").into_iter().take(3).collect();
    let pen_in: Vec<&Row> = rows(data, "penetration")
        .into_iter()
        .filter(|r| num(r.get("pen")).is_some())
        .collect();
    let pen_rows = sort_rows_by(pen_in, "pen", false)?;
    if pen_rows.is_empty() {
        return fail("Enter the penetration readings");
    }
    let mut notes: Vec<String> = Vec::new();
    notes.push(match rule.as_str() {
        "average" => "CBR is the average of the 2.54 mm and 5.08 mm values (template rule).",
        "min" => "CBR is the lower of the 2.54 mm and 5.08 mm values.",
        _ => "CBR is the 2.54 mm value; when the 5.08 mm value is higher the standard asks for a retest and, if confirmed, the 5.08 mm value is used.",
    }.into());
    let empty = Row::new();
    let mut results: Vec<CbrSpecimen> = Vec::new();
    let mut curves = Vec::new();
    for i in 0..3 {
        let col = format!("load_{}", i + 1);
        let mut pts: Vec<(f64, f64)> = Vec::new();
        for r in &pen_rows {
            if num(r.get(&col)).is_some() {
                let p = fget(r, "pen")? * pen_mm;
                pts.push((p, fget(r, &col)? * newton / area));
            }
        }
        if pts.len() < 2 {
            continue;
        }
        let spec: &Row = specimens.get(i).copied().unwrap_or(&empty);
        let manual = num(spec.get("zero_corr"));
        let shift = match manual {
            Some(m) => m * pen_mm,
            None => origin_shift(&pts),
        };
        let xs: Vec<f64> = pts.iter().map(|p| p.0).collect();
        let ys: Vec<f64> = pts.iter().map(|p| p.1).collect();
        let cbrs: Vec<Option<f64>> = STD_STRESS
            .iter()
            .map(|(d, std)| interpolate(d + shift, &xs, &ys).map(|s| s / std * 100.0))
            .collect();
        let (c1, c2) = (cbrs[0], cbrs[1]);
        let Some(c1) = c1 else {
            return fail("The penetration readings must reach 2.54 mm");
        };
        let value = match c2 {
            None => c1,
            Some(c2) if rule == "average" => (c1 + c2) / 2.0,
            Some(c2) if rule == "min" => py::min2(c1, c2),
            Some(c2) => {
                if c2 > c1 {
                    c2
                } else {
                    c1
                }
            }
        };
        let w = if spec.is_empty() {
            None
        } else {
            row_w(spec, "")?
        };
        let mut rho_d = None;
        let (ms, mm, vol) = (
            num(spec.get("m_mold_soil")),
            num(spec.get("m_mold")),
            num(spec.get("volume")),
        );
        if let (Some(ms), Some(mm), Some(vol)) = (ms, mm, vol) {
            if vol != 0.0 {
                let rho_m = (ms - mm) / vol;
                rho_d = Some(rho_m / (1.0 + py::f_or(w, 0.0) / 100.0));
            }
        }
        results.push(CbrSpecimen {
            n: i + 1,
            blows: num(spec.get("blows")),
            w,
            rho_d,
            c1,
            c2,
            cbr: value,
            shift,
            swell: None,
            higher2: c2.is_some_and(|c2| c2 > c1),
        });
        curves.push(series_xy(
            &format!("Specimen {}", i + 1),
            &pts,
            "both",
            false,
        ));
    }
    if results.is_empty() {
        return fail("Enter the load dial readings of at least one specimen");
    }
    if rule == "astm" && results.iter().any(|r| r.higher2) {
        notes.push(
            "The 5.08 mm value is higher than the 2.54 mm value; confirm with a retest.".into(),
        );
    }
    if results.iter().any(|r| r.shift > 0.0) {
        notes.push("The origin of a concave-up load curve was corrected with the tangent at its steepest part.".into());
    }
    // Swell during soaking: dial change over the initial specimen height.
    let swell_in: Vec<&Row> = rows(data, "swell")
        .into_iter()
        .filter(|r| num(r.get("day")).is_some())
        .collect();
    let swell_rows = sort_rows_by(swell_in, "day", false)?;
    let mut swell_series = Vec::new();
    if soaked && !swell_rows.is_empty() {
        for res in results.iter_mut() {
            let col = format!("swell_{}", res.n);
            let mut readings: Vec<(f64, f64)> = Vec::new();
            for r in &swell_rows {
                if num(r.get(&col)).is_some() {
                    let day = fget(r, "day")?;
                    readings.push((day, fget(r, &col)?));
                }
            }
            if readings.is_empty() {
                continue;
            }
            let base = if readings[0].0 == 0.0 {
                readings[0].1
            } else {
                0.0
            };
            let mut pts: Vec<(f64, f64)> = readings
                .iter()
                .map(|(day, dial)| (*day, (dial - base) * swell_factor / height * 100.0))
                .collect();
            if readings[0].0 != 0.0 {
                pts.insert(0, (0.0, 0.0));
            }
            res.swell = pts.last().map(|p| p.1);
            swell_series.push(series_xy(
                &format!("Specimen {}", res.n),
                &pts,
                "both",
                false,
            ));
        }
        if fget(swell_rows[0], "day")? != 0.0 {
            notes.push(
                "There is no reading at day 0; the swell is measured from a zero dial reading."
                    .into(),
            );
        }
    }
    // Compaction and design CBR at the target dry density.
    let proctor_out = proctor(data, "compaction", "compaction_volume")?;
    let mdd = match &proctor_out {
        Some(p) => Some(p.mdd),
        None => opt_num(data, "mdd_manual", None),
    };
    let omc = match &proctor_out {
        Some(p) => Some(p.omc),
        None => opt_num(data, "omc_manual", None),
    };
    let pct = py::py_float(Some(&s(choice(data, "design_pct", "95"))))?;
    let (mut design, mut design_swell, mut target) = (None, None, None);
    let mut dens: Vec<&CbrSpecimen> = results.iter().filter(|r| r.rho_d.is_some()).collect();
    dens.sort_by(|a, b| py::cmp_f(a.rho_d.unwrap_or(0.0), b.rho_d.unwrap_or(0.0)));
    if let (Some(mdd), false) = (mdd, dens.is_empty()) {
        let t = mdd * pct / 100.0;
        target = Some(t);
        if dens.len() >= 2 {
            let xs: Vec<f64> = dens.iter().map(|r| r.rho_d.unwrap_or(0.0)).collect();
            let ys: Vec<f64> = dens.iter().map(|r| r.cbr).collect();
            design = interpolate(t, &xs, &ys);
            if dens.iter().all(|r| r.swell.is_some()) {
                let sw: Vec<f64> = dens.iter().map(|r| r.swell.unwrap_or(0.0)).collect();
                design_swell = interpolate(t, &xs, &sw);
            }
        }
        if design.is_none() && dens.len() >= 2 {
            notes.push("The target dry density is outside the range of the specimens; the design CBR is not interpolated.".into());
        }
    }
    let (cbr_value, swell_value) = match design {
        Some(d) => (d, design_swell),
        None => {
            let main = dens.last().copied().unwrap_or(&results[results.len() - 1]);
            if results.len() > 1 {
                notes.push("CBR is reported for the densest specimen.".into());
            }
            (main.cbr, main.swell)
        }
    };
    let mut values = Vec::new();
    if design.is_some() {
        values.push(item("Design CBR at the target density", rv(design, 1), "%"));
        values.push(item("Target dry density", rv(target, 3), "g/cm³"));
    } else {
        values.push(item("CBR", rf(cbr_value, 1), "%"));
    }
    if swell_value.is_some() {
        values.push(item("Swell", rv(swell_value, 2), "%"));
    }
    if mdd.is_some() {
        values.push(item("Maximum dry density MDD", rv(mdd, 3), "g/cm³"));
    }
    if omc.is_some() {
        values.push(item("Optimum water content OMC", rv(omc, 2), "%"));
    }
    let rating = [
        (3.0, "Very poor"),
        (7.0, "Poor"),
        (20.0, "Fair"),
        (50.0, "Good"),
    ]
    .iter()
    .find(|(limit, _)| cbr_value < *limit)
    .map_or("Very good", |(_, name)| *name);
    values.push(item("Subgrade rating", s(rating), ""));
    let mut tables = vec![table(
        "Specimens",
        &[
            "Specimen",
            "Blows per layer",
            "Water content w (%)",
            "Dry density ρd (g/cm³)",
            "CBR 2.54 mm (%)",
            "CBR 5.08 mm (%)",
            "CBR (%)",
            "Swell (%)",
            "Origin correction (mm)",
        ],
        results
            .iter()
            .map(|r| {
                vec![
                    int(r.n as i64),
                    cell_opt(r.blows),
                    rv(r.w, 2),
                    rv(r.rho_d, 3),
                    rf(r.c1, 2),
                    rv(r.c2, 2),
                    rf(r.cbr, 2),
                    rv(r.swell, 2),
                    rf(r.shift, 2),
                ]
            })
            .collect(),
        None,
        None,
    )];
    let mut charts = vec![chart(
        "Load–penetration curves",
        axis("Penetration (mm)", false, false),
        axis("Piston stress (MPa)", false, false),
        curves,
    )];
    if !dens.is_empty() {
        let pts: Vec<(f64, f64)> = dens
            .iter()
            .map(|r| (r.rho_d.unwrap_or(0.0), r.cbr))
            .collect();
        let mut cbr_dens = vec![series_xy("Specimens", &pts, "both", false)];
        if let Some(t) = target {
            let cbrs: Vec<f64> = dens.iter().map(|r| r.cbr).collect();
            let top = py::fmax(&cbrs).unwrap_or(0.0);
            cbr_dens.push(series_xy(
                "Target dry density",
                &[(t, 0.0), (t, top)],
                "line",
                true,
            ));
        }
        charts.push(chart(
            "CBR versus dry density",
            axis("Dry density ρd (g/cm³)", false, false),
            axis("CBR (%)", false, false),
            cbr_dens,
        ));
    }
    if !swell_series.is_empty() {
        charts.push(chart(
            "Swell during soaking",
            axis("Time (days)", false, false),
            axis("Swell (%)", false, false),
            swell_series,
        ));
    }
    if let Some(p) = proctor_out {
        charts.push(p.chart);
        tables.push(p.table);
        notes.extend(p.notes);
    }
    Ok(Calc {
        summary: vec![
            item("CBR", rf(cbr_value, 1), "%"),
            item("Swell", rv(swell_value, 2), "%"),
        ],
        values,
        tables,
        charts,
        notes,
        method: "ASTM D1883 / SNI 1744:2012 laboratory CBR".into(),
        lab: Some(lab_map(vec![
            ("cbr", rf(cbr_value, 1)),
            ("swell", rv(swell_value, 2)),
            ("mdd", rv(mdd, 3)),
            ("omc", rv(omc, 2)),
            ("condition", s(if soaked { "soaked" } else { "unsoaked" })),
        ])),
    }
    .to_value())
}
