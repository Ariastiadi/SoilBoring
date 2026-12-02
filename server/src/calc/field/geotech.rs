//! 03 Geotechnical: pocket penetrometer, SPT corrections, field vane, permeability, Lugeon,
//! test pit, field CBR and plate load test.

use std::f64::consts::PI;

use serde_json::Value;

use super::{
    c, co, label_of, mean, n, psf_kpa, pts, r, rd, rows, strings, txt, Row, KGCM2, WALL_OPTIONS,
};
use crate::calc::py;
use crate::calcbase::{
    axis, chart, float, int, interpolate, item, linear_fit, num, opt, py_round, py_sum, rnd, s,
    series, table, Calc, CalcError, CalcResult, Data, Item,
};

// --------------------------------------------------------------------------- pocket penetrometer

/// Consistency of fine-grained soil from the unconfined strength (Terzaghi & Peck).
fn consistency_qu(qu_kpa: f64) -> &'static str {
    if qu_kpa < 25.0 {
        "Very soft"
    } else if qu_kpa < 50.0 {
        "Soft"
    } else if qu_kpa < 100.0 {
        "Medium stiff"
    } else if qu_kpa < 200.0 {
        "Stiff"
    } else if qu_kpa < 400.0 {
        "Very stiff"
    } else {
        "Hard"
    }
}

type PpTable = (Vec<Vec<Value>>, Vec<(f64, f64)>, Vec<f64>);

fn pp_table(readings: &[&Row], depth_key: &str) -> PpTable {
    let mut out = Vec::new();
    let mut points = Vec::new();
    let mut qus = Vec::new();
    for row in readings {
        let (Some(qu), Some(depth)) = (n(row, "qu"), n(row, depth_key)) else {
            continue;
        };
        let top = n(row, "top");
        let interval = depth_key == "bottom";
        let mid = match top {
            Some(t) if interval => (t + depth) / 2.0,
            _ => depth,
        };
        let kpa = qu * KGCM2;
        let over = py::truthy(row.get("over_range"));
        qus.push(kpa);
        points.push((kpa, mid));
        let label = if over {
            "Above the instrument range"
        } else {
            consistency_qu(kpa)
        };
        let mut line = Vec::new();
        if interval {
            line.push(co(top));
        }
        line.extend([c(depth), c(qu), c(kpa), c(kpa / 2.0), s(label)]);
        out.push(line);
    }
    (out, points, qus)
}

/// 03.01 pocket penetrometer (borehole qu): kPa, su ≈ qu/2 and consistency.
pub fn pocket_penetrometer(data: &Data) -> CalcResult<Value> {
    let (out, points, qus) = pp_table(&rows(data, "readings")?, "bottom");
    if out.is_empty() {
        return Err(CalcError::new("Enter the readings with depth and qu"));
    }
    let count = int(out.len() as i64);
    Ok(Calc {
        summary: vec![item("Readings", count.clone(), ""), item("Mean qu", r(mean(&qus), 3), "kPa")],
        values: vec![
            item("Readings", count, ""),
            item("Minimum qu", r(py::min_of(&qus), 3), "kPa"),
            item("Maximum qu", r(py::max_of(&qus), 3), "kPa"),
            item("Mean qu", r(mean(&qus), 3), "kPa"),
        ],
        tables: vec![table(
            "Pocket penetrometer",
            &["From (m)", "To (m)", "qu (kg/cm²)", "qu (kPa)", "su ≈ qu/2 (kPa)", "Consistency"],
            out,
            None,
            None,
        )],
        charts: vec![chart(
            "Pocket penetrometer qu",
            axis("qu (kPa)", false, false),
            axis("Depth (m)", false, true),
            vec![series("qu", &pts(&points), "both", false)],
        )],
        notes: strings(&[
            "The pocket penetrometer gives an index of the unconfined strength; su ≈ qu/2 is an estimate only.",
            "Consistency classes after Terzaghi and Peck from qu.",
        ]),
        method: "Pocket penetrometer index".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- SPT

/// Unit weight (kN/m³) estimated from the field N (template table).
fn spt_gamma(n: f64) -> f64 {
    for (limit, gamma) in [
        (3.0, 14.0),
        (5.0, 14.5),
        (10.0, 15.0),
        (18.0, 16.0),
        (26.0, 17.0),
        (40.0, 18.0),
    ] {
        if n < limit {
            return gamma;
        }
    }
    19.0
}

/// Borehole diameter correction CB (Skempton 1986, as tabled by Youd et al. 2001): 65–115 mm
/// 1.00, 150 mm 1.05, 200 mm 1.15, interpolated between; holes under 65 mm take 1.00.
pub fn cb_factor(diameter: Option<f64>) -> f64 {
    match diameter {
        None => 1.0,
        Some(d) if d <= 115.0 => 1.0,
        Some(d) if d <= 150.0 => py_round(1.0 + 0.05 * (d - 115.0) / 35.0, 4),
        Some(d) if d < 200.0 => py_round(1.05 + 0.10 * (d - 150.0) / 50.0, 4),
        Some(_) => 1.15,
    }
}

/// m of rod above the ground when not recorded (Idriss & Boulanger 2010).
pub const DEFAULT_STICK_UP: f64 = 1.5;

/// Rod length correction CR, Youd et al. (2001) Table 2, by rod length (depth + stick-up).
pub fn cr_factor(rod: f64) -> f64 {
    if rod < 3.0 {
        0.75
    } else if rod < 4.0 {
        0.80
    } else if rod < 6.0 {
        0.85
    } else if rod < 10.0 {
        0.95
    } else {
        1.0
    }
}

fn density_class(n: f64, coarse: bool) -> &'static str {
    if coarse {
        if n < 10.0 {
            "Very loose to loose"
        } else if n < 30.0 {
            "Medium dense"
        } else if n < 50.0 {
            "Dense"
        } else {
            "Very dense"
        }
    } else if n < 4.0 {
        "Very soft to soft"
    } else if n < 8.0 {
        "Medium stiff"
    } else if n < 15.0 {
        "Stiff"
    } else if n < 30.0 {
        "Very stiff"
    } else {
        "Hard"
    }
}

fn is_coarse(row: &Row) -> bool {
    let soil = txt(row, "soil").to_lowercase();
    if !soil.is_empty() {
        return matches!(soil.as_str(), "sand" | "coarse" | "gravel");
    }
    let uscs = txt(row, "uscs").to_uppercase();
    uscs.starts_with('S') || uscs.starts_with('G')
}

/// SPT N to N60 and (N1)60.
///
/// `header`: energy_ratio (%), borehole_diameter (mm), sampler ("standard" | "no_liner"),
/// stick_up (m, rod above ground), groundwater (m below ground, blank = none), gamma_w (kN/m³),
/// cn_method ("liao_whitman" | "template").
/// `rows`: depth (m); n or blows; penetration_cm (default 30) or penetration_mm; soil
/// ("sand" | "clay") or uscs; optional unit_weight (kN/m³).
pub fn spt_correction(header: &Data, rows: &[&Row]) -> CalcResult<Value> {
    let er = num(header.get("energy_ratio")).unwrap_or(60.0);
    if er <= 0.0 {
        return Err(CalcError::new(
            "The hammer energy ratio must be greater than zero",
        ));
    }
    let ce = er / 60.0;
    let diameter = num(header.get("borehole_diameter"));
    let cb = cb_factor(diameter);
    let sampler = py::txt(header.get("sampler")).to_lowercase();
    let cs = if matches!(
        sampler.as_str(),
        "no_liner" | "non-standard" | "non_standard"
    ) {
        1.2
    } else {
        1.0
    };
    let stick_in = num(header.get("stick_up"));
    let stick_default = stick_in.is_none();
    let stick = stick_in.unwrap_or(DEFAULT_STICK_UP);
    let gw = num(header.get("groundwater"));
    let gamma_w = py::or(num(header.get("gamma_w")), 9.81);
    let template = py::eq_str(header.get("cn_method"), "template");
    let mut high_stress = 0.0;
    let mut tests: Vec<(f64, f64, f64, &Row)> = Vec::new();
    for row in rows {
        let depth = n(row, "depth");
        let blows = n(row, "n").or_else(|| n(row, "blows"));
        let (Some(depth), Some(blows)) = (depth, blows) else {
            continue;
        };
        let mut pen = n(row, "penetration_cm");
        if pen.is_none() && n(row, "penetration_mm").is_some() {
            pen = Some(py::float_at(row, "penetration_mm")? / 10.0);
        }
        let pen = pen.unwrap_or(30.0);
        if pen <= 0.0 {
            return Err(CalcError::new("The penetration must be greater than zero"));
        }
        tests.push((depth, blows, py::min2(pen, 30.0), row));
    }
    if tests.is_empty() {
        return Err(CalcError::new("Enter the SPT depths and blow counts"));
    }
    tests.sort_by(|a, b| py::cmp_f64(a.0, b.0));
    let mut sv = 0.0;
    let mut last = 0.0;
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut prof_n = Vec::new();
    let mut prof_n60 = Vec::new();
    let mut prof_corr = Vec::new();
    let mut n_refusal = 0i64;
    for &(depth, blows, pen, row) in &tests {
        let nn = blows * 30.0 / pen; // extrapolated to 300 mm at refusal
        let refusal = pen < 30.0;
        if refusal {
            n_refusal += 1;
        }
        let gamma = py::or(n(row, "unit_weight"), spt_gamma(nn));
        sv += (depth - last) * gamma;
        last = depth;
        let u = match gw {
            Some(gw) => gamma_w * py::max2(0.0, depth - gw),
            None => 0.0,
        };
        let sv_eff = sv - u;
        let coarse = is_coarse(row);
        let mut cn: Option<f64> = None;
        if sv_eff > 0.0 {
            if template {
                let p = py::pow(100.0 / sv_eff, if coarse { 0.65 } else { 1.0 })?;
                cn = Some(py::min2(1.7, py::max2(0.577, p)));
            } else if coarse {
                cn = Some(py::min2(1.7, py::sqrt(100.0 / sv_eff)?));
            }
        }
        let cr = cr_factor(depth + stick);
        if coarse && sv_eff > 200.0 {
            high_stress = py::max2(high_stress, sv_eff);
        }
        let n60 = nn * ce * cb * cs * cr;
        let n160 = match cn {
            Some(cn) if coarse => Some(n60 * cn),
            _ => None,
        };
        let ncorr = if coarse { n160 } else { Some(n60) };
        out_rows.push(vec![
            c(depth),
            c(blows),
            c(pen),
            r(Some(nn), 5),
            s(if refusal { "Refusal" } else { "" }),
            s(if coarse { "Sand" } else { "Clay" }),
            c(gamma),
            c(py_round(sv, 2)),
            c(py_round(u, 2)),
            c(py_round(sv_eff, 2)),
            r(cn, 4),
            c(py_round(ce, 4)),
            c(cb),
            c(cs),
            c(cr),
            c(py_round(n60, 3)),
            co(n160.map(|x| py_round(x, 3))),
            co(ncorr.map(|x| py_round(x, 3))),
            s(ncorr.map_or("", |x| density_class(x, coarse))),
        ]);
        prof_n.push((nn, depth));
        prof_n60.push((n60, depth));
        if let Some(x) = ncorr {
            prof_corr.push((x, depth));
        }
    }
    let mut notes = strings(&[
        "N60 = N × CE × CB × CS × CR with CE = ER / 60; (N1)60 = N60 × CN for sand; N corrected is N60 for clay and (N1)60 for sand.",
        "CB after Skempton (1986) / Youd et al. (2001): 1.00 up to 115 mm, 1.05 at 150 mm, 1.15 from 200 mm, interpolated between; CR by rod length (depth + stick-up) after Youd et al. (2001): < 3 m 0.75, 3–4 m 0.80, 4–6 m 0.85, 6–10 m 0.95, 10–30 m 1.00.",
        "CE, CB, CS and CR are applied in every soil to give N60; CN only in sand. EN ISO 22476-3 gives the rod length factor for sands, with 0.75 for 3–4 m.",
        "Unit weight is taken from the row or estimated from N; total stress is summed from the ground surface and pore pressure is hydrostatic below the groundwater level.",
        "Classes from N corrected: sand very loose to loose, medium dense, dense, very dense; clay very soft to soft, medium stiff, stiff, very stiff, hard.",
    ]);
    if template {
        notes.push("CN follows the template: (100/σ'v) to the power 0.65 for sand and 1 for clay, limited to 0.577–1.7.".into());
    } else {
        notes.push("CN = (Pa/σ'v)^0.5 ≤ 1.7 (Liao and Whitman 1986), applied to sand only.".into());
    }
    if n_refusal > 0 {
        notes.push(
            "At refusal N is extrapolated to 300 mm of penetration; treat these values with care."
                .into(),
        );
    }
    if stick_default {
        notes.push("Stick-up not recorded: 1.5 m of rod above the ground is assumed for the rod length (Idriss and Boulanger 2010).".into());
    }
    if diameter.is_some_and(|d| d < 65.0) {
        notes.push("Borehole diameter below the 65–115 mm range of the standard test; CB = 1.00 is used. Note it in the log.".into());
    }
    if last + stick > 30.0 {
        notes.push("Rods longer than 30 m: CR = 1.00 is used; very long rods may lose some energy, which only a measured energy ratio captures.".into());
    }
    if high_stress != 0.0 && !template {
        notes.push("σ'v above 200 kPa in sand: CN is uncertain at such stresses, and Youd et al. (2001) advise against the equation above 300 kPa.".into());
    }
    let count = int(out_rows.len() as i64);
    Ok(Calc {
        summary: vec![
            item("Tests", count.clone(), ""),
            item("CE", rd(ce, 4), ""),
            item(
                "Refusals",
                if n_refusal != 0 {
                    int(n_refusal)
                } else {
                    Value::Null
                },
                "",
            ),
        ],
        values: vec![
            item("Tests", count, ""),
            item("Energy ratio", float(er), "%"),
            item("CE", rd(ce, 4), ""),
            item("CB", float(cb), ""),
            item("CS", float(cs), ""),
            item("Refusals", int(n_refusal), ""),
        ],
        tables: vec![table(
            "SPT corrections",
            &[
                "Depth (m)",
                "Blows",
                "Penetration (cm)",
                "N (300 mm)",
                "Remark",
                "Soil",
                "γ (kN/m³)",
                "σv (kPa)",
                "u (kPa)",
                "σ'v (kPa)",
                "CN",
                "CE",
                "CB",
                "CS",
                "CR",
                "N60",
                "(N1)60",
                "N corrected",
                "Consistency / density",
            ],
            out_rows,
            Some(&[
                "Depth (m)",
                "N (300 mm)",
                "N60",
                "N corrected",
                "Consistency / density",
            ]),
            Some("Remark"),
        )],
        charts: vec![chart(
            "SPT N values",
            axis("N", false, false),
            axis("Depth (m)", false, true),
            vec![
                series("N", &pts(&prof_n), "both", false),
                series("N60", &pts(&prof_n60), "both", false),
                series("N corrected", &pts(&prof_corr), "both", false),
            ],
        )],
        notes,
        method: "SPT energy and overburden corrections (Skempton 1986; Youd et al. 2001)".into(),
        ..Default::default()
    }
    .to_value())
}

/// 03.04 SPT worksheet: the header fields and the `tests` rows of the worksheet.
pub fn spt_corrected(data: &Data) -> CalcResult<Value> {
    spt_correction(data, &rows(data, "tests")?)
}

// --------------------------------------------------------------------------- field vane

/// Vane constants, psf per lb·in (supplier table), by vane size in inches.
pub const VANE_CONSTANTS: [(&str, f64); 3] = [("2", 5.17), ("2.5", 2.59), ("3.625", 0.905)];

struct Strength {
    f: f64,
    t: f64,
    psf: f64,
    kgcm2: f64,
    kpa: f64,
}

/// 03.02 field vane shear test: su peak and remoulded, sensitivity, Bjerrum correction.
pub fn fvst(data: &Data) -> CalcResult<Value> {
    let Some(a) = num(data.get("calib_a")) else {
        return Err(CalcError::new("Calibration slope a is required"));
    };
    let b = py::or(num(data.get("calib_b")), 0.0);
    let arm = py::or(
        num(data.get("torque_arm")),
        py::or(num(data.get("torque_arm_in")), 12.0),
    );
    let size = {
        let t = py::txt(data.get("vane_size"));
        if t.is_empty() {
            "2.5".to_string()
        } else {
            t
        }
    };
    let k = if size == "custom" {
        let (d_mm, h_mm) = (
            num(data.get("vane_diameter_mm")),
            num(data.get("vane_height_mm")),
        );
        let (Some(d_mm), Some(h_mm)) = (d_mm.filter(|x| *x != 0.0), h_mm.filter(|x| *x != 0.0))
        else {
            return Err(CalcError::new("Enter the vane diameter and height"));
        };
        let (d_in, h_in) = (d_mm / 25.4, h_mm / 25.4);
        py::div(144.0, PI * py::pow(d_in, 2.0)? * (h_in / 2.0 + d_in / 6.0))?
    } else if let Some((_, k)) = VANE_CONSTANTS.iter().find(|(key, _)| *key == size) {
        *k
    } else {
        return Err(CalcError::new("Choose the vane size"));
    };
    let readings = rows(data, "readings")?;
    let col = |key: &str| -> Vec<f64> { readings.iter().filter_map(|row| n(row, key)).collect() };
    let (uc, rc, sh) = (col("dial_uc"), col("dial_rc"), col("dial_shaft"));
    if uc.is_empty() {
        return Err(CalcError::new(
            "Enter the dial readings of the undisturbed test",
        ));
    }
    let shaft_dial = py::max_of(&sh).unwrap_or(0.0);
    let f_sh = if shaft_dial > 0.0 {
        a * shaft_dial + b
    } else {
        0.0
    };
    let psf_to_kpa = psf_kpa();
    let strength = |dials: &[f64]| -> Option<Strength> {
        let f = a * py::max_of(dials)? + b;
        let torque = py::max2(0.0, f - f_sh) * arm;
        let psf = k * torque;
        Some(Strength {
            f,
            t: torque,
            psf,
            kgcm2: psf * psf_to_kpa / KGCM2,
            kpa: psf * psf_to_kpa,
        })
    };
    let Some(peak) = strength(&uc) else {
        return Err(CalcError::new(
            "Enter the dial readings of the undisturbed test",
        ));
    };
    let rem = strength(&rc);
    let pi_index = num(data.get("plasticity_index"));
    let mu = match pi_index {
        Some(p) if p > 0.0 => Some(py::min2(1.0, 1.7 - 0.54 * p.log10())),
        _ => None,
    };
    let st = match &rem {
        Some(rem) if rem.kpa > 0.0 => Some(peak.kpa / rem.kpa),
        _ => None,
    };
    let mut values: Vec<Item> = vec![
        item("Vane constant K", r(Some(k), 4), "psf/(lb·in)"),
        item("Peak force", rd(peak.f, 3), "lb"),
        item("Shaft friction force", rd(f_sh, 3), "lb"),
        item("Peak torque", rd(peak.t, 3), "lb·in"),
        item("su peak", rd(peak.psf, 2), "psf"),
        item("su peak", rd(peak.kgcm2, 4), "kg/cm²"),
        item("su peak", rd(peak.kpa, 2), "kPa"),
    ];
    if let Some(rem) = &rem {
        values.extend([
            item("Remoulded force", rd(rem.f, 3), "lb"),
            item("Remoulded torque", rd(rem.t, 3), "lb·in"),
            item("su remoulded", rd(rem.psf, 2), "psf"),
            item("su remoulded", rd(rem.kgcm2, 4), "kg/cm²"),
            item("su remoulded", rd(rem.kpa, 2), "kPa"),
        ]);
    }
    if let Some(st) = st {
        let cls = if st < 2.0 {
            "Insensitive"
        } else if st < 4.0 {
            "Medium sensitive"
        } else if st < 8.0 {
            "Sensitive"
        } else if st < 16.0 {
            "Extra sensitive"
        } else {
            "Quick"
        };
        values.extend([
            item("Sensitivity St", rd(st, 3), ""),
            item("Sensitivity class", s(cls), ""),
        ]);
    }
    if let Some(mu) = mu {
        values.extend([
            item("Bjerrum μ", rd(mu, 3), ""),
            item("Corrected su peak", rd(mu * peak.kpa, 2), "kPa"),
        ]);
        if let Some(rem) = &rem {
            values.push(item("Corrected su remoulded", rd(mu * rem.kpa, 2), "kPa"));
        }
    }
    let rot: Vec<Option<f64>> = readings.iter().map(|row| n(row, "rotation")).collect();
    let curve = |key: &str| -> Vec<(Option<f64>, Option<f64>)> {
        rot.iter()
            .zip(&readings)
            .filter(|(x, _)| x.is_some())
            .map(|(x, row)| (*x, n(row, key)))
            .collect()
    };
    let charts = if rot.iter().any(Option::is_some) {
        vec![chart(
            "Vane dial reading",
            axis("Rotation (°)", false, false),
            axis("Dial reading (div)", false, false),
            vec![
                series("Undisturbed", &curve("dial_uc"), "both", false),
                series("Remoulded", &curve("dial_rc"), "both", false),
                series("Shaft", &curve("dial_shaft"), "both", true),
            ],
        )]
    } else {
        Vec::new()
    };
    let mut notes = strings(&[
        "Force = a × maximum dial reading + b; torque = (force − shaft friction force) × torque arm; su = K × torque.",
        "Conversion uses one foot = 30.48 cm (one psf = 0.04788 kPa).",
        "The shaft friction reading is converted with the same calibration as the vane readings.",
    ]);
    if mu.is_some() {
        notes.push("Bjerrum correction μ = 1.7 − 0.54 log PI, limited to a maximum of one.".into());
    } else {
        notes.push("Enter the plasticity index to apply the Bjerrum correction.".into());
    }
    Ok(Calc {
        summary: vec![
            item("su peak", rd(peak.kpa, 2), "kPa"),
            item(
                "su remoulded",
                rem.as_ref().map_or(Value::Null, |x| rd(x.kpa, 2)),
                "kPa",
            ),
            item("St", st.map_or(Value::Null, |x| rd(x, 3)), ""),
        ],
        values,
        charts,
        notes,
        method: "Field vane shear test (torque to undrained shear strength)".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- permeability

/// Hvorslev (1951) test conditions.
pub const CONDITIONS: [(&str, &str); 4] = [
    ("section", "Uncased section of length L in uniform soil"),
    (
        "section_boundary",
        "Uncased section of length L just below an impermeable layer",
    ),
    ("casing_end", "Open end of a flush casing in uniform soil"),
    (
        "casing_end_boundary",
        "Open end of a flush casing at an impermeable layer",
    ),
];

/// Hvorslev (1951) shape factor F (m) for a test section of length L (m) and diameter D (m).
pub fn shape_factor(condition: &str, length: Option<f64>, diameter: f64) -> CalcResult<f64> {
    if condition == "casing_end" || condition == "casing_end_boundary" {
        return Ok((if condition == "casing_end" { 2.75 } else { 2.0 }) * diameter);
    }
    let length = match length {
        Some(l) if l != 0.0 && l > 0.0 => l,
        _ => return Err(CalcError::new("Enter the length of the test section")),
    };
    let ratio = if condition == "section" {
        py::div(length, diameter)?
    } else {
        py::div(2.0 * length, diameter)?
    };
    py::div(2.0 * PI * length, ratio.asinh())
}

struct Geometry {
    f: f64,
    stick: f64,
    reference: f64,
    below_gwl: bool,
    area: f64,
}

fn perm_geometry(data: &Data) -> CalcResult<Geometry> {
    let Some(top) = num(data.get("test_top")) else {
        return Err(CalcError::new(
            "Depth to the top of the test section is required",
        ));
    };
    let cond = {
        let t = py::txt(data.get("condition"));
        if t.is_empty() {
            "section".to_string()
        } else {
            t
        }
    };
    let length = if cond.starts_with("section") {
        num(data.get("test_length"))
    } else {
        Some(0.0)
    };
    let d_mm = match num(data.get("hole_diameter")) {
        Some(d) if d != 0.0 && d > 0.0 => d,
        _ => return Err(CalcError::new("Diameter of the test section is required")),
    };
    let d = d_mm / 1000.0;
    let f = shape_factor(&cond, length, d)?;
    let stick = py::or(num(data.get("stick_up")), 0.0);
    let centre = top + py::or(length, 0.0) / 2.0;
    let gwl = num(data.get("gwl"));
    let below_gwl = gwl.is_some_and(|g| g <= centre);
    let reference = if below_gwl {
        gwl.unwrap_or(centre)
    } else {
        centre
    };
    let casing = py::or(num(data.get("casing_diameter")), d_mm);
    Ok(Geometry {
        f,
        stick,
        reference,
        below_gwl,
        area: PI * py::pow(casing / 1000.0, 2.0)? / 4.0,
    })
}

fn perm_values(g: &Geometry) -> Vec<Item> {
    vec![
        item("Shape factor F", rd(g.f, 4), "m"),
        item(
            "Test condition",
            s(if g.below_gwl {
                "Below the groundwater level"
            } else {
                "Above the groundwater level"
            }),
            "",
        ),
    ]
}

const PERM_NOTES: [&str; 2] = [
    "Shape factors after Hvorslev (1951): uncased section F = 2πL / asinh(L/D), or asinh(2L/D) below an impermeable layer; flush casing end F = 2.75 D, or 2 D at an impermeable layer.",
    "Below the groundwater level the head is measured to the groundwater level; above it, to the centre of the test section.",
];

/// 03.03 constant head test: k = Q / (F H).
pub fn perm_constant(data: &Data) -> CalcResult<Value> {
    let g = perm_geometry(data)?;
    let level = num(data.get("water_level")).unwrap_or(g.stick);
    let head = num(data.get("head")).unwrap_or(level + g.reference);
    if head <= 0.0 {
        return Err(CalcError::new("The head must be greater than zero"));
    }
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut ks: Vec<f64> = Vec::new();
    let mut elapsed = 0.0;
    let mut points = Vec::new();
    for row in rows(data, "readings")? {
        let (Some(t), Some(v)) = (n(row, "time_min"), n(row, "volume_l")) else {
            continue;
        };
        if t <= 0.0 {
            return Err(CalcError::new("Time intervals must be greater than zero"));
        }
        let q = v / 1000.0 / (t * 60.0); // m³/s
        let k = py::div(q, g.f * head)?;
        elapsed += t;
        ks.push(k);
        points.push((elapsed, k * 100.0));
        out_rows.push(vec![
            c(elapsed),
            c(t),
            c(v),
            r(Some(q * 1000.0 * 60.0), 4),
            c(k),
            c(k * 100.0),
        ]);
    }
    if ks.is_empty() {
        return Err(CalcError::new("Enter the readings with time and volume"));
    }
    let k_all = py_sum(&ks) / ks.len() as f64;
    let last3 = &ks[ks.len().saturating_sub(3)..];
    let k_last = py_sum(last3) / last3.len() as f64;
    let mut values = perm_values(&g);
    values.extend([
        item("Head H", rd(head, 3), "m"),
        item("Readings", int(ks.len() as i64), ""),
        item("k (mean of all readings)", r(Some(k_all), 3), "m/s"),
        item(
            "k (mean of all readings)",
            r(Some(k_all * 100.0), 3),
            "cm/s",
        ),
        item(
            "k (mean of the last three readings)",
            r(Some(k_last), 3),
            "m/s",
        ),
    ]);
    let mut notes = strings(&PERM_NOTES);
    notes.push("k = Q / (F H); the reported k is the mean of all readings, compare it with the last readings for steady flow.".into());
    Ok(Calc {
        summary: vec![
            item("k", r(Some(k_all * 100.0), 3), "cm/s"),
            item("k", r(Some(k_all), 3), "m/s"),
        ],
        values,
        tables: vec![table(
            "Constant head readings",
            &[
                "Elapsed time (min)",
                "Interval (min)",
                "Volume (L)",
                "Flow (L/min)",
                "k (m/s)",
                "k (cm/s)",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![chart(
            "Permeability per reading",
            axis("Elapsed time (min)", false, false),
            axis("k (cm/s)", true, false),
            vec![series("k", &pts(&points), "both", false)],
        )],
        notes,
        method: "Constant head borehole permeability test (Hvorslev)".into(),
        ..Default::default()
    }
    .to_value())
}

fn variable_head(data: &Data, rising: bool) -> CalcResult<Value> {
    let g = perm_geometry(data)?;
    let eq = g.stick + g.reference; // equilibrium level as depth below the top of the casing
    let mut points: Vec<(f64, f64)> = Vec::new();
    for row in rows(data, "readings")? {
        let (Some(t), Some(d)) = (n(row, "time_min"), n(row, "depth_to_water")) else {
            continue;
        };
        let h = if rising { d - eq } else { eq - d };
        if h > 0.0 {
            points.push((t * 60.0, h));
        }
    }
    points.sort_by(py::cmp_pair);
    if points.len() < 2 {
        return Err(CalcError::new(
            "Enter at least two readings with the water level away from the equilibrium level",
        ));
    }
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    for i in 1..points.len() {
        let ((t1, h1), (t2, h2)) = (points[i - 1], points[i]);
        let k = if t2 > t1 && h2 > 0.0 {
            Some(py::div(g.area, g.f * (t2 - t1))? * py::ln(h1 / h2)?)
        } else {
            None
        };
        out_rows.push(vec![c(t2 / 60.0), c(h2), co(k), co(k.map(|k| k * 100.0))]);
    }
    let mut logs = Vec::with_capacity(points.len());
    for (_, h) in &points {
        logs.push(py::ln(*h)?);
    }
    let times: Vec<f64> = points.iter().map(|(t, _)| *t).collect();
    let (_, slope, r2) = linear_fit(&times, &logs)?;
    if slope >= 0.0 {
        return Err(CalcError::new(
            "The head does not decrease with time; check the readings",
        ));
    }
    let k_fit = py::div(-slope * g.area, g.f)?;
    let h0 = points[0].1;
    let mut values = perm_values(&g);
    values.extend([
        item("Standpipe area A", r(Some(g.area), 4), "m²"),
        item("Initial head h0", rd(h0, 3), "m"),
        item("Basic time lag T0", r(Some(-1.0 / slope / 60.0), 4), "min"),
        item("k", r(Some(k_fit), 3), "m/s"),
        item("k", r(Some(k_fit * 100.0), 3), "cm/s"),
        item("Fit r²", rd(r2, 4), ""),
    ]);
    let mut notes = strings(&PERM_NOTES);
    notes.push("k = A ln(h1/h2) / (F (t2 − t1)); the reported k comes from the straight-line fit of ln h against time.".into());
    let ratio: Vec<(f64, f64)> = points.iter().map(|(t, h)| (t / 60.0, h / h0)).collect();
    Ok(Calc {
        summary: vec![
            item("k", r(Some(k_fit * 100.0), 3), "cm/s"),
            item("k", r(Some(k_fit), 3), "m/s"),
        ],
        values,
        tables: vec![table(
            if rising {
                "Rising head readings"
            } else {
                "Falling head readings"
            },
            &[
                "Time (min)",
                "Head h (m)",
                "k for the interval (m/s)",
                "k for the interval (cm/s)",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![chart(
            "Head ratio against time",
            axis("Time (min)", false, false),
            axis("h/h0", true, false),
            vec![series("h/h0", &pts(&ratio), "both", false)],
        )],
        notes,
        method: format!(
            "{} head borehole permeability test (Hvorslev)",
            if rising { "Rising" } else { "Falling" }
        ),
        ..Default::default()
    }
    .to_value())
}

/// 03.03 falling head test.
pub fn perm_falling(data: &Data) -> CalcResult<Value> {
    variable_head(data, false)
}

/// 03.03 rising head test (bail or pump down, then record the recovery).
pub fn perm_rising(data: &Data) -> CalcResult<Value> {
    variable_head(data, true)
}

// --------------------------------------------------------------------------- Lugeon

/// Pressure units to bar.
pub const PRESSURE_TO_BAR: [(&str, f64); 4] = [
    ("bar", 1.0),
    ("kgcm2", 0.980665),
    ("mpa", 10.0),
    ("kpa", 0.01),
];

struct Stage {
    name: String,
    pg: f64,
    q: f64,
    p: f64,
    lu: f64,
}

/// 03.03 packer (Lugeon) test: Lu = (Q/L)(10/P) per stage and Houlsby flow regime.
pub fn lugeon(data: &Data) -> CalcResult<Value> {
    let (Some(top), Some(bottom)) = (num(data.get("test_top")), num(data.get("test_bottom")))
    else {
        return Err(CalcError::new(
            "Enter the top and bottom of the test section",
        ));
    };
    let length = bottom - top;
    if length <= 0.0 {
        return Err(CalcError::new(
            "The bottom of the test section must be below its top",
        ));
    }
    let unit_key = {
        let t = py::txt(data.get("pressure_unit"));
        if t.is_empty() {
            "bar".to_string()
        } else {
            t
        }
    };
    let unit = PRESSURE_TO_BAR
        .iter()
        .find(|(k, _)| *k == unit_key)
        .map_or(1.0, |(_, v)| *v);
    let gauge_h = py::or(num(data.get("gauge_height")), 0.0);
    let centre = (top + bottom) / 2.0;
    let gwl = num(data.get("gwl"));
    let column = gauge_h + gwl.map_or(centre, |g| py::min2(g, centre));
    let p_water = 9.81 * column / 100.0; // bar
    let mut stages: Vec<Stage> = Vec::new();
    for (i, row) in rows(data, "stages")?.into_iter().enumerate() {
        let (p, v, flow) = (n(row, "pressure"), n(row, "volume_l"), n(row, "flow_lpm"));
        let t = py::or(n(row, "duration_min"), 10.0);
        let Some(p) = p else {
            continue;
        };
        if v.is_none() && flow.is_none() {
            continue;
        }
        let q = flow.unwrap_or_else(|| py::or(v, 0.0) / t);
        let loss = py::or(n(row, "friction_loss"), 0.0) * unit;
        let p_eff = p * unit + p_water - loss;
        if p_eff <= 0.0 {
            return Err(CalcError::new(
                "The effective pressure must be greater than zero",
            ));
        }
        let lu = q / length * 10.0 / p_eff;
        let name = {
            let t = txt(row, "stage");
            if t.is_empty() {
                (i + 1).to_string()
            } else {
                t
            }
        };
        stages.push(Stage {
            name,
            pg: p,
            q,
            p: p_eff,
            lu,
        });
    }
    if stages.len() < 3 {
        return Err(CalcError::new("Enter at least three pressure stages"));
    }
    let lus: Vec<f64> = stages.iter().map(|st| st.lu).collect();
    let (rep, regime) = houlsby(&lus);
    let out_rows: Vec<Vec<Value>> = stages
        .iter()
        .map(|st| {
            vec![
                s(&st.name),
                c(st.pg),
                c(py_round(st.p, 3)),
                c(py_round(st.q, 3)),
                c(py_round(st.q / length, 4)),
                c(py_round(st.lu, 3)),
            ]
        })
        .collect();
    let per_stage: Vec<(f64, f64)> = stages
        .iter()
        .enumerate()
        .map(|(i, st)| ((i + 1) as f64, st.lu))
        .collect();
    let flow: Vec<(f64, f64)> = stages.iter().map(|st| (st.p, st.q / length)).collect();
    Ok(Calc {
        summary: vec![item("Lugeon value", r(Some(rep), 3), "Lu"), item("Flow behaviour", s(regime), "")],
        values: vec![
            item("Test section length", rd(length, 3), "m"),
            item("Water column to the section", rd(column, 3), "m"),
            item("Water column pressure", rd(p_water, 3), "bar"),
            item("Flow behaviour", s(regime), ""),
            item("Lugeon value", r(Some(rep), 3), "Lu"),
            item("Approximate k", r(Some(rep * 1.3e-7), 2), "m/s"),
        ],
        tables: vec![table(
            "Pressure stages",
            &[
                "Stage",
                "Gauge pressure",
                "Effective pressure (bar)",
                "Flow (L/min)",
                "Flow per metre (L/min/m)",
                "Lugeon (Lu)",
            ],
            out_rows,
            None,
            None,
        )],
        charts: vec![
            chart(
                "Lugeon value per stage",
                axis("Stage", false, false),
                axis("Lugeon (Lu)", false, false),
                vec![series("Lu", &pts(&per_stage), "both", false)],
            ),
            chart(
                "Flow against pressure",
                axis("Effective pressure (bar)", false, false),
                axis("Flow per metre (L/min/m)", false, false),
                vec![series("Stages", &pts(&flow), "both", false)],
            ),
        ],
        notes: strings(&[
            "Lu = (Q / L) × (10 / P) with Q in L/min, L in m and P the effective pressure at the test section in bar.",
            "Effective pressure = gauge pressure + water column from the gauge to the groundwater level (or to the section centre when it is dry) − friction loss.",
            "The flow behaviour and the reported value follow Houlsby (1976): laminar the mean, turbulent the highest-pressure stage, dilation and void filling the lowest, wash-out the highest.",
            "The permeability shown uses one Lugeon ≈ 1.3 × 10⁻⁷ m/s and is approximate.",
        ]),
        method: "Water pressure (Lugeon) test, Houlsby (1976) interpretation".into(),
        ..Default::default()
    }
    .to_value())
}

/// Representative Lugeon value and flow regime (Houlsby 1976) from the stage values A-B-C-B-A.
fn houlsby(lus: &[f64]) -> (f64, &'static str) {
    let mean = py_sum(lus) / lus.len() as f64;
    let lo = py::min_of(lus).unwrap_or(0.0);
    let hi = py::max_of(lus).unwrap_or(0.0);
    if hi <= 1e-12 {
        return (0.0, "Laminar");
    }
    if hi - lo <= 0.2 * mean {
        return (mean, "Laminar");
    }
    let (first, last) = (lus[0], lus[lus.len() - 1]);
    let mid = lus.len() / 2;
    let peak = lus[mid];
    let rising = lus.windows(2).all(|w| w[0] <= w[1] * 1.05);
    let falling = lus.windows(2).all(|w| w[0] >= w[1] * 0.95);
    if rising && last > first * 1.2 {
        return (last, "Wash-out");
    }
    if falling && last < first / 1.2 {
        return (last, "Void filling");
    }
    let others: Vec<f64> = lus[..mid].iter().chain(&lus[mid + 1..]).copied().collect();
    let o_max = py::max_of(&others).unwrap_or(0.0);
    let o_min = py::min_of(&others).unwrap_or(0.0);
    if peak > o_max * 1.2 {
        return (o_min, "Dilation");
    }
    if peak < o_min / 1.2 {
        return (peak, "Turbulent");
    }
    if last > first * 1.2 {
        return (last, "Wash-out");
    }
    if last < first / 1.2 {
        return (last, "Void filling");
    }
    (mean, "Not clear")
}

// --------------------------------------------------------------------------- test pit

/// 03.06 test pit: layer thicknesses and pocket penetrometer readings.
pub fn test_pit(data: &Data) -> CalcResult<Value> {
    // (top, bottom, row)
    let mut layers: Vec<(f64, f64, Vec<Value>)> = Vec::new();
    for row in rows(data, "layers")? {
        let (Some(top), Some(bottom)) = (n(row, "top"), n(row, "bottom")) else {
            continue;
        };
        if bottom <= top {
            return Err(CalcError::new("A layer bottom must be below its top"));
        }
        let wall = txt(row, "wall");
        layers.push((
            top,
            bottom,
            vec![
                c(top),
                c(bottom),
                c(py_round(bottom - top, 3)),
                s(txt(row, "uscs").to_uppercase()),
                s(txt(row, "description")),
                s(label_of(&WALL_OPTIONS, &wall).unwrap_or("")),
            ],
        ));
    }
    layers.sort_by(|a, b| py::cmp_f64(a.0, b.0));
    let (pp, points, qus) = pp_table(&rows(data, "pocket")?, "depth");
    if layers.is_empty() && pp.is_empty() {
        return Err(CalcError::new(
            "Enter the layers or the pocket penetrometer readings",
        ));
    }
    let mut notes: Vec<String> = Vec::new();
    let gaps = layers.windows(2).any(|w| (w[1].0 - w[0].1).abs() > 1e-6);
    if gaps {
        notes.push("The layers are not continuous; check the depths.".into());
    }
    let total = num(data.get("total_depth"));
    let deepest = layers.last().map(|l| l.1);
    if let (Some(d), Some(total)) = (deepest, total) {
        if (d - total).abs() > 1e-6 {
            notes.push("The deepest layer does not reach the total depth of the pit.".into());
        }
    }
    let mut tables = Vec::new();
    let layer_count = int(layers.len() as i64);
    if !layers.is_empty() {
        tables.push(table(
            "Layers",
            &[
                "From (m)",
                "To (m)",
                "Thickness (m)",
                "USCS",
                "Description",
                "Pit wall",
            ],
            layers.into_iter().map(|l| l.2).collect(),
            None,
            None,
        ));
    }
    if !pp.is_empty() {
        tables.push(table(
            "Pocket penetrometer",
            &[
                "Depth (m)",
                "qu (kg/cm²)",
                "qu (kPa)",
                "su ≈ qu/2 (kPa)",
                "Consistency",
            ],
            pp,
            None,
            None,
        ));
        notes.push("The pocket penetrometer gives an index of the unconfined strength; su ≈ qu/2 is an estimate only.".into());
    }
    let mut values = vec![item("Layers", layer_count.clone(), "")];
    if let Some(d) = deepest {
        values.push(item("Logged depth", float(d), "m"));
    }
    if !qus.is_empty() {
        values.extend([
            item("Minimum qu", r(py::min_of(&qus), 3), "kPa"),
            item("Maximum qu", r(py::max_of(&qus), 3), "kPa"),
        ]);
    }
    let charts = if points.is_empty() {
        Vec::new()
    } else {
        vec![chart(
            "Pocket penetrometer qu",
            axis("qu (kPa)", false, false),
            axis("Depth (m)", false, true),
            vec![series("qu", &pts(&points), "both", false)],
        )]
    };
    Ok(Calc {
        summary: vec![
            item("Layers", layer_count, ""),
            item("Logged depth", deepest.map_or(Value::Null, float), "m"),
        ],
        values,
        tables,
        charts,
        notes,
        method: "Test pit log".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- field CBR

/// Test, zero correction, p at 0.1 in, CBR at 0.1 in, p at 0.2 in, CBR at 0.2 in, reported CBR.
type CbrRow = (
    String,
    f64,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
);

/// 03.07 in-place CBR: pressure from the proving ring, zero correction, CBR at 0.1 and 0.2 in.
pub fn cbr_field(data: &Data) -> CalcResult<Value> {
    let ring = match num(data.get("ring_factor")) {
        Some(x) if x != 0.0 => x,
        _ => return Err(CalcError::new("Proving ring factor is required")),
    };
    let area = py::or(num(data.get("piston_area")), 3.0);
    let rule = {
        let t = py::txt(data.get("report_rule"));
        if t.is_empty() {
            "astm".to_string()
        } else {
            t
        }
    };
    let mut keyed: Vec<(f64, &Row)> = Vec::new();
    for row in rows(data, "readings")? {
        if n(row, "penetration").is_some() {
            keyed.push((py::float_at(row, "penetration")?, row));
        }
    }
    keyed.sort_by(|a, b| py::cmp_f64(a.0, b.0));
    if keyed.len() < 3 {
        return Err(CalcError::new("Enter the penetration readings"));
    }
    let pen: Vec<f64> = keyed.iter().map(|(p, _)| *p).collect();
    let mut results: Vec<CbrRow> = Vec::new();
    let mut curves = Vec::new();
    let mut reported: Vec<f64> = Vec::new();
    let mut notes = strings(&["Pressure = dial reading × ring factor / piston area; CBR = corrected pressure / standard pressure (1000 psi at 0.1 in, 1500 psi at 0.2 in) × 100."]);
    let mut tbl: Vec<Vec<Value>> = pen
        .iter()
        .map(|p| vec![c(*p), c(py_round(p * 25.4, 2))])
        .collect();
    for name in ["a", "b", "c"] {
        let dials: Vec<Option<f64>> = keyed
            .iter()
            .map(|(_, row)| n(row, &format!("dial_{name}")))
            .collect();
        if dials.iter().all(Option::is_none) {
            for line in &mut tbl {
                line.push(Value::Null);
            }
            continue;
        }
        let pairs: Vec<(f64, f64)> = pen
            .iter()
            .zip(&dials)
            .filter_map(|(p, d)| d.map(|d| (*p, d * ring / area)))
            .collect();
        for (line, d) in tbl.iter_mut().zip(&dials) {
            line.push(co(d.map(|d| py_round(d * ring / area, 2))));
        }
        let xs: Vec<f64> = pairs.iter().map(|p| p.0).collect();
        let ps: Vec<f64> = pairs.iter().map(|p| p.1).collect();
        let shift = py::or(num(data.get(&format!("zero_{name}"))), 0.0);
        let p1 = interpolate(0.1 + shift, &xs, &ps);
        let p2 = interpolate(0.2 + shift, &xs, &ps);
        let cbr1 = p1.map(|p| p / 1000.0 * 100.0);
        let cbr2 = p2.map(|p| p / 1500.0 * 100.0);
        let rep = match (cbr1, cbr2) {
            (Some(a), Some(b)) if rule == "average" => Some((a + b) / 2.0),
            (Some(a), Some(b)) if b > a => Some(b),
            _ => cbr1,
        };
        if let Some(rep) = rep {
            reported.push(rep);
        }
        let label = format!("Test {}", name.to_uppercase());
        curves.push(series(
            &label,
            &pairs
                .iter()
                .map(|(x, y)| (Some(x - shift), Some(*y)))
                .collect::<Vec<_>>(),
            "both",
            false,
        ));
        results.push((
            label,
            shift,
            rnd(p1, 5),
            rnd(cbr1, 4),
            rnd(p2, 5),
            rnd(cbr2, 4),
            rnd(rep, 4),
        ));
    }
    if results.is_empty() {
        return Err(CalcError::new(
            "Enter the dial readings of at least one test",
        ));
    }
    if rule == "average" {
        notes.push("The reported CBR is the average of the values at 0.1 in and 0.2 in, as in the template; ASTM D4429 reports the value at 0.1 in.".into());
    } else {
        notes.push("The reported CBR is the value at 0.1 in; when the value at 0.2 in is higher it is reported instead and the test should be repeated to confirm it.".into());
    }
    notes.push("Enter a zero correction when the curve is concave upward at the start; the curve is then shifted by that penetration.".into());
    let avg = mean(&reported);
    let mut values: Vec<Item> = Vec::new();
    for (label, _, _, cbr1, _, cbr2, rep) in &results {
        values.extend([
            item(format!("CBR {label} at 0.1 in"), opt(*cbr1), "%"),
            item(format!("CBR {label} at 0.2 in"), opt(*cbr2), "%"),
            item(format!("CBR {label}"), opt(*rep), "%"),
        ]);
    }
    values.push(item("CBR (mean of the tests)", r(avg, 4), "%"));
    let result_rows: Vec<Vec<Value>> = results
        .into_iter()
        .map(|(label, shift, p1, cbr1, p2, cbr2, rep)| {
            vec![
                s(label),
                c(shift),
                co(p1),
                co(cbr1),
                co(p2),
                co(cbr2),
                co(rep),
            ]
        })
        .collect();
    Ok(Calc {
        summary: vec![item("CBR", r(avg, 4), "%")],
        values,
        tables: vec![
            table(
                "CBR results",
                &[
                    "Test",
                    "Zero correction (in)",
                    "Pressure at 0.1 in (psi)",
                    "CBR at 0.1 in (%)",
                    "Pressure at 0.2 in (psi)",
                    "CBR at 0.2 in (%)",
                    "Reported CBR (%)",
                ],
                result_rows,
                None,
                None,
            ),
            table(
                "Pressure readings",
                &[
                    "Penetration (in)",
                    "Penetration (mm)",
                    "Pressure A (psi)",
                    "Pressure B (psi)",
                    "Pressure C (psi)",
                ],
                tbl,
                None,
                None,
            ),
        ],
        charts: vec![chart(
            "Pressure against penetration",
            axis("Corrected penetration (in)", false, false),
            axis("Pressure (psi)", false, false),
            curves,
        )],
        notes,
        method: "In-place CBR (ASTM D4429)".into(),
        ..Default::default()
    }
    .to_value())
}

// --------------------------------------------------------------------------- plate load test

/// Typical Poisson's ratio by soil.
pub const POISSON: [(&str, f64); 5] = [
    ("gravel", 0.27),
    ("sand", 0.30),
    ("silt", 0.35),
    ("silty_clay", 0.38),
    ("clay", 0.42),
];

/// Yield pressure from two straight lines fitted on log pressure against log settlement.
fn bilinear_yield(points: &[(f64, f64)]) -> CalcResult<Option<f64>> {
    let mut data: Vec<(f64, f64)> = Vec::new();
    for &(p, s) in points {
        if p > 0.0 && s > 0.0 {
            data.push((p.log10(), s.log10()));
        }
    }
    if data.len() < 4 {
        return Ok(None);
    }
    let mut best: Option<(f64, f64)> = None;
    for k in 2..data.len() - 1 {
        let (a, b) = (&data[..k], &data[k - 1..]);
        let fit = |part: &[(f64, f64)]| {
            linear_fit(
                &part.iter().map(|p| p.0).collect::<Vec<_>>(),
                &part.iter().map(|p| p.1).collect::<Vec<_>>(),
            )
        };
        let (Ok((a0, a1, _)), Ok((b0, b1, _))) = (fit(a), fit(b)) else {
            continue;
        };
        let mut ra = Vec::with_capacity(a.len());
        for (x, y) in a {
            ra.push(py::pow(y - a0 - a1 * x, 2.0)?);
        }
        let mut rb = Vec::with_capacity(b.len());
        for (x, y) in b {
            rb.push(py::pow(y - b0 - b1 * x, 2.0)?);
        }
        let sse = py_sum(&ra) + py_sum(&rb);
        if (a1 - b1).abs() < 1e-9 || b1 <= a1 {
            continue;
        }
        let x = (a0 - b0) / (b1 - a1);
        if best.is_none_or(|(e, _)| sse < e) {
            best = Some((sse, x));
        }
    }
    match best {
        Some((_, x)) => Ok(Some(py::pow(10.0, x)?)),
        None => Ok(None),
    }
}

struct PlatePoint {
    step: f64,
    kg: f64,
    p: f64,
    s: f64,
    loading: bool,
}

/// 03.08 plate load test: pressure–settlement curve, yield, allowable pressure, k at 1.25 mm, E.
pub fn plt(data: &Data) -> CalcResult<Value> {
    let b_mm = match num(data.get("plate_diameter")) {
        Some(b) if b != 0.0 && b > 0.0 => b,
        _ => return Err(CalcError::new("Plate diameter or width is required")),
    };
    let ring = match num(data.get("ring_factor")) {
        Some(x) if x != 0.0 => x,
        _ => return Err(CalcError::new("Proving ring factor is required")),
    };
    let square = py::eq_str(data.get("plate_shape"), "square");
    let b = b_mm / 1000.0;
    let area = if square { b * b } else { PI * b * b / 4.0 }; // m²
    let resolution = py::or(num(data.get("dial_resolution")), 0.01);
    let zeros: Vec<f64> = (1..=3)
        .map(|i| py::or(num(data.get(&format!("zero_{i}"))), 0.0))
        .collect();
    // step, ring division, mean dial reading, in the order the steps first appear
    let mut steps: Vec<(f64, Option<f64>, Option<f64>)> = Vec::new();
    for row in rows(data, "readings")? {
        let Some(step) = n(row, "step") else {
            continue;
        };
        py::int_of(step)?;
        let key = step.trunc() + 0.0; // Python int(step), -0.0 and 0.0 alike
        let i = match steps.iter().position(|(k, _, _)| *k == key) {
            Some(i) => i,
            None => {
                steps.push((key, None, None));
                steps.len() - 1
            }
        };
        if let Some(div) = n(row, "ring_div") {
            steps[i].1 = Some(div);
        }
        let used: Vec<f64> = (1..=3)
            .filter_map(|j| n(row, &format!("dial_{j}")).map(|d| d - zeros[j - 1]))
            .collect();
        if !used.is_empty() {
            steps[i].2 = Some(py_sum(&used) / used.len() as f64);
        }
    }
    let mut points = vec![PlatePoint {
        step: 0.0,
        kg: 0.0,
        p: 0.0,
        s: 0.0,
        loading: true,
    }];
    let mut peak = 0.0;
    for &(step, div, dial) in &steps {
        let (Some(div), Some(dial)) = (div, dial) else {
            continue;
        };
        let kg = div * ring;
        let p = py::div(kg * 9.80665 / 1000.0, area)?; // kPa
        let loading = kg >= peak;
        peak = py::max2(peak, kg);
        points.push(PlatePoint {
            step,
            kg,
            p,
            s: dial * resolution,
            loading,
        });
    }
    if points.len() < 3 {
        return Err(CalcError::new(
            "Enter the readings of at least two load steps",
        ));
    }
    let load: Vec<&PlatePoint> = points.iter().filter(|p| p.loading).collect();
    let unload: Vec<&PlatePoint> = points.iter().filter(|p| !p.loading).collect();
    let soil = {
        let t = py::txt(data.get("soil"));
        if t.is_empty() {
            "clay".to_string()
        } else {
            t
        }
    };
    let nu = num(data.get("poisson")).unwrap_or_else(|| {
        POISSON
            .iter()
            .find(|(k, _)| *k == soil)
            .map_or(0.35, |(_, v)| *v)
    });
    let io = if square { 0.886 } else { PI / 4.0 };
    let fs = py::or(num(data.get("factor_of_safety")), 2.0);
    let mut q_yield = num(data.get("yield_pressure"));
    let mut source = "Entered";
    if q_yield.is_none() {
        q_yield = bilinear_yield(&load.iter().map(|p| (p.p, p.s)).collect::<Vec<_>>())?;
        source = "Two-line fit on the log–log curve";
    }
    let ps: Vec<f64> = load.iter().map(|p| p.p).collect();
    let ss: Vec<f64> = load.iter().map(|p| p.s).collect();
    let q_allow = q_yield.map(|q| q / fs);
    let s_allow = q_allow.and_then(|q| interpolate(q, &ps, &ss));
    let p125 = interpolate(1.25, &ss, &ps);
    let k125 = p125.map(|p| p / 1.25); // kPa/mm = MN/m³
    let (e_mod, kv) = match (q_allow, s_allow) {
        (Some(q), Some(sa)) if q != 0.0 && sa != 0.0 => (
            Some(io * (1.0 - py::pow(nu, 2.0)?) * q * b_mm / sa / 1000.0),
            Some(q / sa),
        ),
        _ => (None, None),
    };
    let mut notes = strings(&[
        "Pressure = ring reading × ring factor / plate area; settlement = mean of the dial readings at the end of each step minus the zero readings.",
        "The modulus of subgrade reaction k is the pressure at 1.25 mm settlement divided by 1.25 mm for the plate tested; pavement values refer to a 762 mm (30 in) plate and a smaller plate gives a higher k.",
        "For clay k scales with the plate width: k for a 762 mm plate ≈ k × B / 762.",
        "E = Io (1 − ν²) q B / s for a rigid plate (Io = π/4 circular, 0.886 square), taken at the allowable pressure.",
    ]);
    if q_yield.is_none() {
        notes.push("The yield pressure could not be found; enter it from the log–log plot.".into());
    }
    let max_s = py::max_of(&points.iter().map(|p| p.s).collect::<Vec<_>>());
    let values = vec![
        item("Plate area", rd(area * 1e4, 2), "cm²"),
        item("Maximum pressure", r(py::max_of(&ps), 4), "kPa"),
        item("Maximum settlement", r(max_s, 4), "mm"),
        item("Poisson's ratio ν", float(nu), ""),
        item("Shape factor Io", rd(io, 3), ""),
        item("Yield pressure", r(q_yield, 4), "kPa"),
        item(
            "Yield pressure",
            match q_yield {
                Some(q) if q != 0.0 => r(Some(q / KGCM2), 4),
                _ => Value::Null,
            },
            "kg/cm²",
        ),
        item(
            "Yield pressure from",
            s(if q_yield.is_some() { source } else { "" }),
            "",
        ),
        item("Allowable pressure", r(q_allow, 4), "kPa"),
        item("Settlement at the allowable pressure", r(s_allow, 4), "mm"),
        item("Kv at the allowable pressure", r(kv, 4), "MN/m³"),
        item("k at 1.25 mm (plate tested)", r(k125, 4), "MN/m³"),
        item(
            "k for a 762 mm plate (clay)",
            r(k125.map(|k| k * b_mm / 762.0), 4),
            "MN/m³",
        ),
        item("Elastic modulus E", r(e_mod, 4), "MPa"),
    ];
    let out_rows: Vec<Vec<Value>> = points
        .iter()
        .map(|p| {
            vec![
                py::int_value(p.step),
                s(if p.loading { "Loading" } else { "Unloading" }),
                c(py_round(p.kg, 2)),
                c(py_round(p.p, 3)),
                c(py_round(p.p / KGCM2, 5)),
                c(py_round(p.s, 4)),
            ]
        })
        .collect();
    let load_curve: Vec<(f64, f64)> = load.iter().map(|p| (p.p, p.s)).collect();
    let unload_curve: Vec<(f64, f64)> = if unload.is_empty() {
        Vec::new()
    } else {
        load.last()
            .into_iter()
            .chain(unload.iter())
            .map(|p| (p.p, p.s))
            .collect()
    };
    let log_load: Vec<(f64, f64)> = load
        .iter()
        .filter(|p| p.p > 0.0 && p.s > 0.0)
        .map(|p| (p.p, p.s))
        .collect();
    let positive: Vec<f64> = ss.iter().copied().filter(|s| *s > 0.0).collect();
    let yield_line: Vec<(f64, f64)> = match q_yield {
        Some(q) if q != 0.0 && !positive.is_empty() => vec![
            (q, py::min_of(&positive).unwrap_or(0.0)),
            (q, py::max_of(&ss).unwrap_or(0.0)),
        ],
        _ => Vec::new(),
    };
    let charts = vec![
        chart(
            "Pressure against settlement",
            axis("Pressure (kPa)", false, false),
            axis("Settlement (mm)", false, true),
            vec![
                series("Loading", &pts(&load_curve), "both", false),
                series("Unloading", &pts(&unload_curve), "both", false),
            ],
        ),
        chart(
            "Log pressure against log settlement",
            axis("Pressure (kPa)", true, false),
            axis("Settlement (mm)", true, false),
            vec![
                series("Loading", &pts(&log_load), "points", false),
                series("Yield pressure", &pts(&yield_line), "line", true),
            ],
        ),
    ];
    Ok(Calc {
        summary: vec![
            item("Yield pressure", r(q_yield, 4), "kPa"),
            item("Allowable pressure", r(q_allow, 4), "kPa"),
            item("k at 1.25 mm", r(k125, 4), "MN/m³"),
            item("E", r(e_mod, 4), "MPa"),
        ],
        values,
        tables: vec![table(
            "Pressure and settlement",
            &[
                "Step",
                "Branch",
                "Load (kg)",
                "Pressure (kPa)",
                "Pressure (kg/cm²)",
                "Settlement (mm)",
            ],
            out_rows,
            None,
            None,
        )],
        charts,
        notes,
        method: "Plate load test (ASTM D1194 / D1196)".into(),
        ..Default::default()
    }
    .to_value())
}
