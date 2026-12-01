//! Calculations of the compaction-control and site-safety worksheets: sand cone field density
//! (03.09), dynamic cone penetrometer (03.10) and the pre-drilling checklist / permit to work
//! (01.05) (port of `backend/app/calc_qc.py`).
//!
//! Sources:
//! - Sand cone: SNI 2828:2011 and ASTM D1556/D1556M; relative compaction against the Proctor
//!   test (SNI 1742:2008 / ASTM D698, SNI 1743:2008 / ASTM D1557); speedy moisture after ASTM D4944.
//! - DCP: ASTM D6951/D6951M and the Indonesian DCP guideline (SE Menteri PU 04/SE/M/2010).
//! - Checklist: 29 CFR 1926 Subpart P, ISO 45001:2018, Permenaker 5/2018, OSHA 3071.

use serde_json::{Map, Value};

use super::py;
use crate::calcbase::{
    axis, chart, float, fmt_g, int, interpolate, item, num, opt, py_sum, rnd, s, series, table,
    Calc, CalcError, CalcFn, CalcResult, Data, Item,
};

type Row = Map<String, Value>;

/// m/s²: unit weight in kN/m³ = density in g/cm³ × g.
pub const G: f64 = 9.80665;

/// The worksheet calculations of this module, by their Python names.
pub fn registry() -> Vec<(&'static str, CalcFn)> {
    vec![
        ("calc_qc.predrill_checklist", predrill_checklist),
        ("calc_qc.sand_cone", sand_cone),
        ("calc_qc.dcp", dcp),
    ]
}

fn rows<'a>(data: &'a Data, key: &str) -> CalcResult<Vec<&'a Row>> {
    py::dict_rows(data.get(key))
}

fn txt(row: &Row, key: &str) -> String {
    py::txt(row.get(key))
}

fn n(row: &Row, key: &str) -> Option<f64> {
    num(row.get(key))
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(py_sum(values) / values.len() as f64)
    }
}

fn c(x: f64) -> Value {
    Value::from(x)
}

fn co(x: Option<f64>) -> Value {
    x.map_or(Value::Null, Value::from)
}

fn r(x: Option<f64>, digits: i32) -> Value {
    opt(rnd(x, digits))
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

// --------------------------------------------------------------------------- 03.09 sand cone

/// ASTM D1556 Table 1: minimum test hole volume and moisture sample by maximum particle size.
pub fn hole_minimum(max_particle: &str) -> Option<(f64, f64)> {
    match max_particle {
        "4.75" => Some((710.0, 100.0)),
        "12.5" => Some((1415.0, 250.0)),
        "25" => Some((2125.0, 500.0)),
        "50" => Some((2830.0, 1000.0)),
        _ => None,
    }
}

/// Speedy (calcium carbide) gauges read the water content on the wet mass; w = R / (100 − R) × 100.
pub fn speedy_to_dry_basis(reading: f64) -> CalcResult<f64> {
    if reading >= 100.0 {
        return Err(CalcError::new("A speedy reading must be below 100 %"));
    }
    Ok(reading / (100.0 - reading) * 100.0)
}

fn sand_density(data: &Data) -> CalcResult<(f64, &'static str, Vec<Vec<Value>>)> {
    let direct = num(data.get("sand_density"));
    let mut out = Vec::new();
    let mut found = Vec::new();
    for (i, row) in rows(data, "calibration")?.into_iter().enumerate() {
        let (Some(m), Some(v)) = (n(row, "mass"), n(row, "volume")) else {
            continue;
        };
        if v <= 0.0 {
            return Err(CalcError::new(
                "The calibration container volume must be above zero",
            ));
        }
        found.push(m / v);
        out.push(vec![int(i as i64 + 1), c(m), c(v), c(m / v)]);
    }
    if let Some(d) = direct {
        return Ok((d, "entered", out));
    }
    if found.is_empty() {
        return Err(CalcError::new(
            "Enter the bulk density of the sand, or the calibration container mass and volume",
        ));
    }
    Ok((py_sum(&found) / found.len() as f64, "calibration", out))
}

fn cone_mass(data: &Data) -> CalcResult<(f64, Vec<Vec<Value>>)> {
    let direct = num(data.get("cone_mass"));
    let mut out = Vec::new();
    let mut found = Vec::new();
    for (i, row) in rows(data, "cone_trials")?.into_iter().enumerate() {
        let (Some(a), Some(b)) = (n(row, "before"), n(row, "after")) else {
            continue;
        };
        found.push(a - b);
        out.push(vec![int(i as i64 + 1), c(a), c(b), c(a - b)]);
    }
    if let Some(d) = direct {
        return Ok((d, out));
    }
    if found.is_empty() {
        return Err(CalcError::new(
            "Enter the mass of sand that fills the cone and base plate",
        ));
    }
    Ok((py_sum(&found) / found.len() as f64, out))
}

fn moisture(row: &Row) -> CalcResult<(Option<f64>, &'static str)> {
    if let (Some(tin), Some(wet), Some(dry)) = (n(row, "w_tin"), n(row, "w_wet"), n(row, "w_dry")) {
        if dry <= tin || wet < dry {
            return Ok((None, "Oven masses not valid"));
        }
        return Ok((Some((wet - dry) / (dry - tin) * 100.0), "Oven"));
    }
    if let Some(w) = n(row, "w") {
        return Ok((Some(w), "Entered"));
    }
    if let Some(speedy) = n(row, "speedy") {
        return Ok((Some(speedy_to_dry_basis(speedy)?), "Speedy"));
    }
    Ok((None, ""))
}

/// 03.09 sand cone: hole volume from calibrated sand, wet and dry density, relative compaction.
pub fn sand_cone(data: &Data) -> CalcResult<Value> {
    let (rho_sand, sand_from, calib_rows) = sand_density(data)?;
    if !(1.0..=2.0).contains(&rho_sand) {
        return Err(CalcError::new(
            "The bulk density of the sand should be between 1.0 and 2.0 g/cm³; check the calibration",
        ));
    }
    let (cone, cone_rows) = cone_mass(data)?;
    let mdd = num(data.get("mdd"));
    let mdd_set = mdd.is_some_and(|m| m != 0.0);
    let omc = num(data.get("omc"));
    let spec = num(data.get("spec_min")).unwrap_or(95.0);
    let tolerance = num(data.get("moisture_tolerance"));
    let gs = num(data.get("gs"));
    let minimum = hole_minimum(&py::txt(data.get("max_particle")));
    let mut notes = strings(&[
        "Sand in the hole = (jar + sand before − jar + sand after) − sand in the cone; hole volume V = sand in the hole / ρ sand.",
        "Wet density ρ = wet soil from the hole / V; dry density ρd = ρ / (1 + w/100); relative compaction RC = ρd / ρd,max × 100.",
    ]);
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut wet_densities: Vec<Option<f64>> = Vec::new();
    let mut moisture_from: Vec<String> = Vec::new();
    let mut plot: Vec<(f64, f64)> = Vec::new();
    let mut rcs: Vec<f64> = Vec::new();
    let (mut passed, mut failed) = (0i64, 0i64);
    let mut small_holes: Vec<String> = Vec::new();
    let mut bad_rows = 0usize;
    for row in rows(data, "points")? {
        let name = txt(row, "point");
        let (before, after, wet_soil) = (
            n(row, "mass_before"),
            n(row, "mass_after"),
            n(row, "wet_soil"),
        );
        let (false, Some(before), Some(after), Some(wet_soil)) =
            (name.is_empty(), before, after, wet_soil)
        else {
            continue;
        };
        let used = before - after;
        let in_hole = used - cone;
        if in_hole <= 0.0 {
            bad_rows += 1;
            out_rows.push(vec![
                s(&name),
                s(txt(row, "location")),
                r(Some(used), 5),
                r(Some(in_hole), 5),
                Value::Null,
                Value::Null,
                Value::Null,
                s(""),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                s(""),
                s("No sand left in the hole: check the masses"),
            ]);
            wet_densities.push(None);
            moisture_from.push(String::new());
            continue;
        }
        let volume = in_hole / rho_sand;
        let rho_wet = wet_soil / volume;
        let (w, mut w_from) = moisture(row)?;
        let rho_dry = match w {
            Some(w) => Some(py::div(rho_wet, 1.0 + w / 100.0)?),
            None => None,
        };
        let rc = match rho_dry {
            Some(d) if mdd_set => Some(d / mdd.unwrap_or(1.0) * 100.0),
            _ => None,
        };
        let dw = match (w, omc) {
            (Some(w), Some(o)) => Some(w - o),
            _ => None,
        };
        let mut verdict = "";
        if let Some(rc) = rc {
            let mut ok = rc >= spec - 1e-9;
            if let (true, Some(tol), Some(dw)) = (ok, tolerance, dw) {
                if dw.abs() > tol + 1e-9 {
                    ok = false;
                }
            }
            verdict = if ok { "Pass" } else { "Fail" };
            if ok {
                passed += 1;
            } else {
                failed += 1;
            }
            rcs.push(rc);
        }
        let mut remark = if w_from == "Oven masses not valid" {
            "Oven masses not valid: wet ≥ dry > container"
        } else {
            ""
        };
        if w_from == "Oven masses not valid" {
            w_from = "";
        }
        if let Some((min_volume, _)) = minimum {
            if volume < min_volume {
                small_holes.push(name.clone());
                remark = "Hole below the minimum volume";
            }
        }
        if let (Some(d), Some(w)) = (rho_dry, w) {
            plot.push((w, d));
        }
        let wet_r = rnd(Some(rho_wet), 4);
        out_rows.push(vec![
            s(&name),
            s(txt(row, "location")),
            r(Some(used), 5),
            r(Some(in_hole), 5),
            r(Some(volume), 5),
            opt(wet_r),
            r(w, 3),
            s(w_from),
            r(rho_dry, 4),
            r(rho_dry.map(|d| d * G), 4),
            r(rc, 4),
            r(dw, 3),
            s(verdict),
            s(remark),
        ]);
        wet_densities.push(wet_r);
        moisture_from.push(w_from.to_string());
    }
    if out_rows.is_empty() {
        return Err(CalcError::new(
            "Enter at least one test point with the jar masses and the wet soil mass",
        ));
    }
    if bad_rows == out_rows.len() {
        return Err(CalcError::new(
            "The sand used is not more than the sand in the cone; check the jar masses and the cone correction",
        ));
    }
    if bad_rows > 0 {
        notes.push("At some points the sand used is not more than the sand in the cone; those points are not calculated.".into());
    }
    if !mdd_set {
        notes.push(
            "Enter the maximum dry density of the Proctor test to get the relative compaction."
                .into(),
        );
    } else {
        notes.push("A point passes when its relative compaction reaches the specification.".into());
        if tolerance.is_some() {
            notes.push("A point also fails when its water content is further from the OMC than the allowed deviation.".into());
        }
    }
    if moisture_from.iter().any(|m| m == "Speedy") {
        notes.push("Speedy readings are converted from the wet-mass basis with w = R / (100 − R) × 100; check them against oven water contents (ASTM D4944).".into());
    }
    if !small_holes.is_empty() {
        notes.push("Some holes are smaller than the ASTM D1556 minimum volume for the largest particle size; see the remark column.".into());
    }
    if sand_from == "calibration" && calib_rows.len() < 3 {
        notes.push("ASTM D1556 asks for at least three determinations of the sand bulk density; their average is used.".into());
    }
    if wet_densities
        .iter()
        .any(|w| w.is_some_and(|w| !(1.2..=2.6).contains(&w)))
    {
        notes.push(
            "A wet density outside 1.2–2.6 g/cm³ is unusual for compacted soil; check the masses."
                .into(),
        );
    }
    let mut tables = vec![table(
        "Field density",
        &[
            "Point",
            "Location / layer",
            "Sand used (g)",
            "Sand in the hole (g)",
            "Hole volume (cm³)",
            "Wet density (g/cm³)",
            "Water content (%)",
            "Moisture from",
            "Dry density (g/cm³)",
            "Dry unit weight (kN/m³)",
            "Relative compaction (%)",
            "w − OMC (%)",
            "Result",
            "Remark",
        ],
        out_rows.clone(),
        Some(&[
            "Point",
            "Dry density (g/cm³)",
            "Water content (%)",
            "Relative compaction (%)",
            "Result",
        ]),
        Some("Remark"),
    )];
    if !calib_rows.is_empty() {
        tables.push(table(
            "Sand calibration",
            &[
                "Trial",
                "Sand in the container (g)",
                "Container volume (cm³)",
                "Bulk density (g/cm³)",
            ],
            calib_rows,
            None,
            None,
        ));
    }
    if !cone_rows.is_empty() {
        tables.push(table(
            "Cone correction",
            &[
                "Trial",
                "Jar + sand before (g)",
                "Jar + sand after (g)",
                "Sand in the cone (g)",
            ],
            cone_rows,
            None,
            None,
        ));
    }
    let mut charts = Vec::new();
    if !plot.is_empty() {
        let ws: Vec<f64> = plot.iter().map(|p| p.0).collect();
        let lo = py::max2(0.0, py::min_of(&ws).unwrap_or(0.0) - 3.0);
        let hi = py::max_of(&ws).unwrap_or(0.0) + 3.0;
        let mut lines = vec![series(
            "Test points",
            &plot
                .iter()
                .map(|&(x, y)| (Some(x), Some(y)))
                .collect::<Vec<_>>(),
            "points",
            false,
        )];
        if let (true, Some(mdd)) = (mdd_set, mdd) {
            lines.push(series(
                "γd,max",
                &[(Some(lo), Some(mdd)), (Some(hi), Some(mdd))],
                "line",
                true,
            ));
            let min_line = mdd * spec / 100.0;
            lines.push(series(
                "Specified minimum",
                &[(Some(lo), Some(min_line)), (Some(hi), Some(min_line))],
                "line",
                true,
            ));
        }
        if let Some(gs) = gs.filter(|g| *g != 0.0) {
            let steps = 12.0;
            let mut pts = Vec::new();
            for i in 0..=12 {
                let w = lo + (hi - lo) * i as f64 / steps;
                pts.push((Some(w), Some(py::div(gs, 1.0 + w * gs / 100.0)?)));
            }
            lines.push(series("Zero air voids", &pts, "line", false));
        }
        charts.push(chart(
            "Dry density against water content",
            axis("Water content (%)", false, false),
            axis("Dry density (g/cm³)", false, false),
            lines,
        ));
    }
    let mean_rc = mean(&rcs);
    let lowest = py::min_of(&rcs);
    let mut values = vec![
        item("Bulk density of the sand", r(Some(rho_sand), 4), "g/cm³"),
        item("Sand in the cone", r(Some(cone), 5), "g"),
        item("Test points", int(out_rows.len() as i64), ""),
    ];
    if let (true, Some(mdd)) = (mdd_set, mdd) {
        values.extend([
            item("Maximum dry density", float(mdd), "g/cm³"),
            item("Specification", float(spec), "%"),
            item("Points passed", int(passed), ""),
            item("Points failed", int(failed), ""),
            item("Mean relative compaction", r(mean_rc, 4), "%"),
            item("Lowest relative compaction", r(lowest, 4), "%"),
        ]);
    }
    if let Some(omc) = omc {
        values.push(item("Optimum water content", float(omc), "%"));
    }
    let proctor = py::txt(data.get("proctor_ref"));
    if !proctor.is_empty() {
        values.push(item("Proctor test", s(proctor), ""));
    }
    Ok(Calc {
        summary: vec![
            item("Mean relative compaction", r(mean_rc, 4), "%"),
            item(
                "Passed",
                if rcs.is_empty() { Value::Null } else { s(format!("{passed}/{}", passed + failed)) },
                "",
            ),
            item("Lowest RC", r(lowest, 4), "%"),
        ],
        values,
        tables,
        charts,
        notes,
        method: "Sand cone field density (SNI 2828:2011, ASTM D1556) and relative compaction against the Proctor test"
            .into(),
        lab: None,
    }
    .to_value())
}

// --------------------------------------------------------------------------- 03.10 DCP

/// CBR (%) from the DCP index (mm/blow, 8 kg hammer). `method`: "astm" (default), "cl", "ch"
/// or "binamarga".
pub fn cbr_from_dpi(dpi: f64, method: &str) -> CalcResult<f64> {
    if dpi <= 0.0 {
        return Err(CalcError::new("The DCP index must be above zero"));
    }
    match method {
        "cl" => py::div(1.0, py::pow(0.017019 * dpi, 2.0)?),
        "ch" => py::div(1.0, 0.002871 * dpi),
        "binamarga" => py::pow(10.0, 2.8135 - 1.313 * py::log10(dpi)?),
        _ => py::pow(10.0, 2.465 - 1.12 * py::log10(dpi)?),
    }
}

/// The correlation's text for the notes.
pub fn cbr_method_text(method: &str) -> &'static str {
    match method {
        "cl" => "CBR = 1 / (0.017019 × DPI)² (ASTM D6951, CL soils with CBR < 10)",
        "ch" => "CBR = 1 / (0.002871 × DPI) (ASTM D6951, CH soils)",
        "binamarga" => "log CBR = 2.8135 − 1.313 log DCP (Indonesian DCP guideline, 60° cone)",
        _ => {
            "log CBR = 2.465 − 1.12 log DPI (ASTM D6951, all soils except CL with CBR < 10 and CH)"
        }
    }
}

struct DcpLayer {
    description: String,
    top: f64,
    bottom: f64,
}

/// 03.10 DCP: penetration per blow per interval and per layer, CBR by correlation.
pub fn dcp(data: &Data) -> CalcResult<Value> {
    let factor = if py::txt(data.get("hammer")) == "4.6" {
        2.0
    } else {
        1.0
    };
    let method = {
        let m = py::txt(data.get("correlation"));
        if m.is_empty() {
            "astm".to_string()
        } else {
            m
        }
    };
    let cumulative = py::txt(data.get("blows_mode")) == "cumulative";
    let start = py::or(num(data.get("start_depth")), 0.0);
    let raw: Vec<&Row> = rows(data, "readings")?
        .into_iter()
        .filter(|row| n(row, "reading").is_some() && n(row, "blows").is_some())
        .collect();
    if raw.len() < 2 {
        return Err(CalcError::new(
            "Enter at least two readings (the zero reading and one set of blows)",
        ));
    }
    let mut blows: Vec<f64> = Vec::new();
    let mut readings: Vec<f64> = Vec::new();
    let mut total = 0.0;
    for (i, row) in raw.iter().enumerate() {
        let b = py::or(n(row, "blows"), 0.0);
        let p = py::or(n(row, "reading"), 0.0);
        if b < 0.0 {
            return Err(CalcError::new("Blows cannot be negative"));
        }
        total = if cumulative || i == 0 { b } else { total + b };
        blows.push(total);
        readings.push(p);
    }
    let zero_entered = num(data.get("zero_reading"));
    let zero = if blows[0] == 0.0 {
        readings[0]
    } else {
        let z = zero_entered.unwrap_or(0.0);
        blows.insert(0, 0.0);
        readings.insert(0, z);
        z
    };
    let depth: Vec<f64> = readings.iter().map(|p| start + (p - zero)).collect();
    for i in 1..blows.len() {
        if blows[i] < blows[i - 1] {
            return Err(CalcError::new(
                "The cumulative blows must not decrease; check the blow counts",
            ));
        }
        if depth[i] < depth[i - 1] {
            return Err(CalcError::new(
                "The penetration readings must not decrease; check the readings",
            ));
        }
    }
    let mut notes = vec![
        "DCP index DPI = penetration between two readings / blows × hammer factor (1 for the 8 kg hammer, 2 for the 4.6 kg hammer).".to_string(),
        cbr_method_text(&method).to_string(),
    ];
    if factor == 2.0 {
        notes.push("4.6 kg hammer: the DCP index is doubled before the correlation, as ASTM D6951 prescribes.".into());
    }
    let mut interval_rows: Vec<Vec<Value>> = Vec::new();
    let mut interval_cbr: Vec<Option<f64>> = Vec::new();
    let mut profile: Vec<(Option<f64>, Option<f64>)> = Vec::new();
    let mut low_dpi = false;
    for i in 1..blows.len() {
        let db = blows[i] - blows[i - 1];
        let dp = depth[i] - depth[i - 1];
        if db <= 0.0 {
            continue;
        }
        let dpi = dp / db * factor;
        let cbr = if dpi > 0.0 {
            Some(cbr_from_dpi(dpi, &method)?)
        } else {
            None
        };
        if dpi < 1.0 {
            low_dpi = true;
        }
        let cbr_r = rnd(cbr, 4);
        interval_rows.push(vec![
            r(Some(depth[i - 1]), 5),
            r(Some(depth[i]), 5),
            c(db),
            r(Some(dp), 4),
            r(Some(dpi), 4),
            opt(cbr_r),
        ]);
        interval_cbr.push(cbr_r);
        if let Some(cbr) = cbr {
            profile.push((Some(cbr), Some(depth[i - 1])));
            profile.push((Some(cbr), Some(depth[i])));
        }
    }
    if interval_rows.is_empty() {
        return Err(CalcError::new("No set of blows with penetration was found"));
    }
    let mut layers_in: Vec<DcpLayer> = rows(data, "layers")?
        .into_iter()
        .filter_map(|row| match (n(row, "top"), n(row, "bottom")) {
            (Some(top), Some(bottom)) => Some(DcpLayer {
                description: txt(row, "description"),
                top,
                bottom,
            }),
            _ => None,
        })
        .collect();
    let auto = layers_in.is_empty();
    let first_depth = depth[0];
    let final_depth = depth[depth.len() - 1];
    if auto {
        layers_in.push(DcpLayer {
            description: "Whole test".into(),
            top: first_depth,
            bottom: final_depth,
        });
    }
    let mut layer_rows: Vec<Vec<Value>> = Vec::new();
    // (description, dpi, cbr) of the layers with a CBR, rounded as in the table
    let mut layer_cbr: Vec<(Option<f64>, Option<f64>)> = Vec::new();
    let mut layer_lines: Vec<(Option<f64>, Option<f64>)> = Vec::new();
    for layer in &layers_in {
        let (top, bottom) = (layer.top, layer.bottom);
        if bottom <= top {
            return Err(CalcError::new("A layer's bottom must be below its top"));
        }
        let b_top = interpolate(top, &depth, &blows);
        let b_bot = interpolate(bottom, &depth, &blows);
        let (Some(b_top), Some(b_bot)) = (b_top, b_bot) else {
            layer_rows.push(vec![
                s(&layer.description),
                c(top),
                c(bottom),
                Value::Null,
                Value::Null,
                Value::Null,
                s("Outside the tested depth"),
            ]);
            layer_cbr.push((None, None));
            continue;
        };
        if b_bot - b_top <= 0.0 {
            layer_rows.push(vec![
                s(&layer.description),
                c(top),
                c(bottom),
                r(Some(b_bot - b_top), 4),
                Value::Null,
                Value::Null,
                s("No blows in this layer"),
            ]);
            layer_cbr.push((None, None));
            continue;
        }
        let dpi = (bottom - top) / (b_bot - b_top) * factor;
        let cbr = cbr_from_dpi(dpi, &method)?;
        let (dpi_r, cbr_r) = (rnd(Some(dpi), 4), rnd(Some(cbr), 4));
        layer_rows.push(vec![
            s(&layer.description),
            r(Some(top), 5),
            r(Some(bottom), 5),
            r(Some(b_bot - b_top), 4),
            opt(dpi_r),
            opt(cbr_r),
            s(""),
        ]);
        layer_cbr.push((dpi_r, cbr_r));
        layer_lines.push((Some(cbr), Some(top)));
        layer_lines.push((Some(cbr), Some(bottom)));
    }
    if low_dpi {
        notes.push("A DCP index below 1 mm/blow means near refusal (gravel, rock or a very stiff layer); the CBR there is outside the correlation.".into());
    }
    if interval_cbr.iter().any(|x| x.is_some_and(|v| v > 100.0)) {
        notes.push(
            "CBR above 100 % is outside the range of the correlations; report it as > 100 %."
                .into(),
        );
    }
    if auto {
        notes.push("No layers were entered: one layer over the whole test is used. Enter the layer boundaries seen on the cumulative-blows chart to get a CBR per layer.".into());
    }
    notes.push("The CBR from a DCP is an estimate; confirm design values with field or laboratory CBR tests.".into());
    // weakest layer: the first with the lowest reported CBR
    let mut weakest: Option<(Option<f64>, f64)> = None;
    for (dpi_r, cbr_r) in &layer_cbr {
        if let Some(cbr) = cbr_r {
            if weakest.is_none_or(|(_, best)| *cbr < best) {
                weakest = Some((*dpi_r, *cbr));
            }
        }
    }
    let values = vec![
        item("Hammer factor", float(factor), ""),
        item("Final depth", r(Some(final_depth), 5), "mm"),
        item("Total blows", float(blows[blows.len() - 1]), ""),
    ];
    let blow_pts: Vec<(Option<f64>, Option<f64>)> = blows
        .iter()
        .zip(&depth)
        .map(|(b, d)| (Some(*b), Some(*d)))
        .collect();
    let charts = vec![
        chart(
            "Cumulative blows against depth",
            axis("Cumulative blows", false, false),
            axis("Depth (mm)", false, true),
            vec![series("Blows", &blow_pts, "both", false)],
        ),
        chart(
            "CBR against depth",
            axis("CBR (%)", true, false),
            axis("Depth (mm)", false, true),
            vec![
                series("Per interval", &profile, "line", false),
                series("Per layer", &layer_lines, "line", true),
            ],
        ),
    ];
    Ok(Calc {
        summary: vec![
            item("Weakest layer CBR", co(weakest.map(|w| w.1)), "%"),
            item("DCP index", co(weakest.and_then(|w| w.0)), "mm/blow"),
            item("Final depth", r(Some(final_depth), 5), "mm"),
        ],
        values,
        tables: vec![
            table(
                "Layers",
                &["Layer", "From (mm)", "To (mm)", "Blows", "DCP index (mm/blow)", "CBR (%)", "Remark"],
                layer_rows,
                Some(&["Layer", "From (mm)", "To (mm)", "CBR (%)"]),
                Some("Remark"),
            ),
            table(
                "Readings",
                &["From (mm)", "To (mm)", "Blows", "Penetration (mm)", "DCP index (mm/blow)", "CBR (%)"],
                interval_rows,
                None,
                None,
            ),
        ],
        charts,
        notes,
        method: "Dynamic cone penetrometer (ASTM D6951; Indonesian DCP guideline, SE Menteri PU 04/SE/M/2010)".into(),
        lab: None,
    }
    .to_value())
}

// --------------------------------------------------------------------------- 01.05 checklist

/// Answer labels.
pub const YNA: [(&str, &str); 3] = [("yes", "Yes"), ("no", "No"), ("na", "N.A.")];

/// key, label, group, critical (a "No" on a critical item stops the work).
pub const CHECK_ITEMS: [(&str, &str, &str, bool); 23] = [
    (
        "utility_drawings",
        "Utility drawings and permits checked with the owner",
        "Underground and overhead utilities",
        true,
    ),
    (
        "utility_scan",
        "Point scanned with a cable / pipe locator (CAT & Genny)",
        "Underground and overhead utilities",
        true,
    ),
    (
        "hand_dig",
        "Inspection pit hand-dug to 1.5 m before drilling",
        "Underground and overhead utilities",
        false,
    ),
    (
        "overhead_lines",
        "Clear of overhead power lines (safe distance kept)",
        "Underground and overhead utilities",
        true,
    ),
    (
        "access_route",
        "Access route safe for the rig and vehicles",
        "Access and ground",
        false,
    ),
    (
        "ground_bearing",
        "Ground firm and level for the rig (mats or platform if soft)",
        "Access and ground",
        true,
    ),
    (
        "water_work",
        "Work over water: pontoon checked, life jackets and rescue boat",
        "Access and ground",
        true,
    ),
    (
        "rig_inspection",
        "Daily rig inspection done and signed",
        "Rig and equipment",
        true,
    ),
    (
        "emergency_stop",
        "Emergency stop works; rotating parts guarded",
        "Rig and equipment",
        true,
    ),
    (
        "wire_ropes",
        "Wire ropes, hooks, shackles and slings in good condition",
        "Rig and equipment",
        true,
    ),
    (
        "leaks",
        "No hydraulic, fuel or oil leaks; spill kit on site",
        "Rig and equipment",
        false,
    ),
    (
        "ppe",
        "PPE worn: helmet, safety boots, gloves, glasses, hearing protection, vest",
        "People and PPE",
        true,
    ),
    (
        "crew_fit",
        "Crew fit for work; no alcohol or drugs; competent operator",
        "People and PPE",
        true,
    ),
    (
        "toolbox",
        "Toolbox talk held and the JSA explained to the crew",
        "People and PPE",
        true,
    ),
    (
        "first_aid",
        "First aid kit on site and a trained first aider",
        "Emergency preparedness",
        true,
    ),
    (
        "fire_extinguisher",
        "Fire extinguisher on site and inspected",
        "Emergency preparedness",
        true,
    ),
    (
        "emergency_contacts",
        "Emergency contacts and the nearest hospital known to the crew",
        "Emergency preparedness",
        true,
    ),
    (
        "barricade",
        "Work area barricaded with signage; public kept out",
        "Site control",
        true,
    ),
    (
        "traffic",
        "Traffic control where the work is near a road",
        "Site control",
        false,
    ),
    (
        "housekeeping",
        "Housekeeping: tools, rods and samples stored safely",
        "Site control",
        false,
    ),
    (
        "height",
        "Work at height on the mast: harness and anchor point",
        "Working at height",
        true,
    ),
    (
        "weather",
        "Weather suitable; stop rule for lightning and heavy rain briefed",
        "Weather",
        true,
    ),
    (
        "excavation_protection",
        "Pit or trench deeper than 1.5 m: sloped, benched or shored",
        "Excavation",
        true,
    ),
];

/// Excavation soil types (OSHA 1926 Subpart P Appendix A).
pub const SOIL_TYPES: [(&str, &str); 4] = [
    ("rock", "Stable rock"),
    ("A", "Type A (cohesive, qu ≥ 144 kPa)"),
    ("B", "Type B (qu 48–144 kPa, angular gravel, silt)"),
    ("C", "Type C (qu ≤ 48 kPa, granular, submerged or seeping)"),
];

/// OSHA 1926 Subpart P Appendix B: maximum allowable slope (H : V) for excavations under 20 ft (6.1 m).
pub fn slope_hv(soil: &str) -> Option<f64> {
    match soil {
        "rock" => Some(0.0),
        "A" => Some(0.75),
        "B" => Some(1.0),
        "C" => Some(1.5),
        _ => None,
    }
}

/// JSA risk levels.
pub const RISK: [(&str, &str); 3] = [("low", "Low"), ("medium", "Medium"), ("high", "High")];

fn answer_label(a: &str) -> &'static str {
    YNA.iter()
        .find(|(k, _)| *k == a)
        .map_or("Not answered", |(_, v)| v)
}

/// 01.05 pre-drilling checklist: fit to start when no critical item is answered "No".
pub fn predrill_checklist(data: &Data) -> CalcResult<Value> {
    let answers: Vec<String> = CHECK_ITEMS
        .iter()
        .map(|(key, _, _, _)| py::txt(data.get(*key)))
        .collect();
    let extra: Vec<&Row> = rows(data, "other_checks")?
        .into_iter()
        .filter(|row| !txt(row, "item").is_empty())
        .collect();
    let jsa: Vec<&Row> = rows(data, "jsa")?
        .into_iter()
        .filter(|row| !txt(row, "step").is_empty() || !txt(row, "hazard").is_empty())
        .collect();
    if answers.iter().all(String::is_empty) && extra.is_empty() && jsa.is_empty() {
        return Err(CalcError::new("Answer the checklist items"));
    }
    let mut table_rows: Vec<Vec<Value>> = Vec::new();
    let mut blocking: Vec<String> = Vec::new();
    let mut actions: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut counts = [0i64; 4]; // yes, no, na, not answered
    let mut count = |a: &str| {
        let i = match a {
            "yes" => 0,
            "no" => 1,
            "na" => 2,
            _ => 3,
        };
        counts[i] += 1;
    };
    for ((_, label, group, critical), a) in CHECK_ITEMS.iter().zip(&answers) {
        count(a);
        table_rows.push(vec![
            s(*group),
            s(*label),
            s(if *critical { "Critical" } else { "" }),
            s(answer_label(a)),
        ]);
        if a == "no" {
            if *critical {
                blocking.push(label.to_string());
            } else {
                actions.push(label.to_string());
            }
        } else if a.is_empty() && *critical {
            missing.push(label.to_string());
        }
    }
    for row in &extra {
        let a = txt(row, "answer");
        let critical = py::truthy(row.get("critical"));
        count(&a);
        let name = txt(row, "item");
        table_rows.push(vec![
            s("Other"),
            s(&name),
            s(if critical { "Critical" } else { "" }),
            s(answer_label(&a)),
        ]);
        if a == "no" {
            if critical {
                blocking.push(name);
            } else {
                actions.push(name);
            }
        } else if a.is_empty() && critical {
            missing.push(name);
        }
    }
    let mut notes: Vec<String> = Vec::new();
    let depth = num(data.get("excavation_depth"));
    let soil = py::txt(data.get("soil_type"));
    let mut values: Vec<Item> = Vec::new();
    if let Some(depth) = depth.filter(|d| *d > 0.0) {
        values.push(item("Excavation depth", float(depth), "m"));
        if depth >= 1.5 {
            if soil.is_empty() {
                missing.push("Soil type for the excavation".into());
            } else if let Some(hv) = slope_hv(&soil) {
                let angle = if hv == 0.0 {
                    90.0
                } else {
                    (1.0 / hv).atan().to_degrees()
                };
                values.extend([
                    item(
                        "Maximum slope (H:V)",
                        s(if hv != 0.0 {
                            format!("{} : 1", fmt_g(hv))
                        } else {
                            "Vertical".to_string()
                        }),
                        "",
                    ),
                    item("Slope angle", r(Some(angle), 3), "°"),
                    item(
                        "Set-back of the top edge each side",
                        r(Some(depth * hv), 3),
                        "m",
                    ),
                ]);
                notes.push("Excavations 1.5 m (5 ft) deep or more need sloping, benching or shoring unless they are entirely in stable rock (29 CFR 1926.652).".into());
            }
            if depth > 6.1 {
                notes.push("Excavations deeper than 6.1 m (20 ft) need a protective system designed by a registered professional engineer (29 CFR 1926.652(b)).".into());
            }
        } else {
            notes.push("Excavation shallower than 1.5 m: no protective system is required unless a competent person sees signs of cave-in (29 CFR 1926.652(a)).".into());
        }
    }
    let high_open = jsa
        .iter()
        .any(|row| txt(row, "risk") == "high" && txt(row, "control").is_empty());
    if high_open {
        missing.push("Controls for the high-risk JSA steps".into());
    }
    if jsa.is_empty() {
        notes.push("Add the job safety analysis (step, hazard, control, PPE, responsible) before work starts.".into());
    }
    let status = if !blocking.is_empty() {
        notes.push("Work must not start until the critical items answered No are corrected and the checklist is signed again.".into());
        "Not fit to start"
    } else if !missing.is_empty() {
        notes.push("Answer every critical item (Yes, No or N.A.) before work starts.".into());
        "Checklist incomplete"
    } else if !actions.is_empty() {
        notes.push("Work may start; close the items answered No as soon as possible.".into());
        "Fit to start, with actions"
    } else {
        "Fit to start"
    };
    let mut all_values = vec![
        item("Result", s(status), ""),
        item("Items answered Yes", int(counts[0]), ""),
        item("Items answered No", int(counts[1]), ""),
        item("Items N.A.", int(counts[2]), ""),
        item("Not answered", int(counts[3]), ""),
    ];
    all_values.extend(values);
    let mut tables = vec![table(
        "Checklist",
        &["Group", "Item", "Critical", "Answer"],
        table_rows,
        Some(&["Answer", "Item"]),
        Some("Critical"),
    )];
    if !blocking.is_empty() || !actions.is_empty() || !missing.is_empty() {
        let resolve: Vec<Vec<Value>> = blocking
            .iter()
            .map(|x| vec![s(x), s("Stops the work")])
            .chain(missing.iter().map(|x| vec![s(x), s("Not answered")]))
            .chain(actions.iter().map(|x| vec![s(x), s("Action needed")]))
            .collect();
        tables.insert(
            0,
            table("Items to resolve", &["Item", "Kind"], resolve, None, None),
        );
    }
    notes.push("Critical items stop the work when answered No; the other items need an action but do not stop the work.".into());
    Ok(Calc {
        summary: vec![
            item("Result", s(status), ""),
            item("Critical items No", int(blocking.len() as i64), ""),
            item("Not answered", int(missing.len() as i64), ""),
        ],
        values: all_values,
        tables,
        charts: Vec::new(),
        notes,
        method: "Pre-drilling checklist and permit to work (29 CFR 1926 Subpart P, OSHA 3071 job hazard analysis, ISO 45001:2018)"
            .into(),
        lab: None,
    }
    .to_value())
}

#[cfg(test)]
mod tests;
