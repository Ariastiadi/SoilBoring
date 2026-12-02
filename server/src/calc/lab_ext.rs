//! Laboratory calculations 05.19 to 05.23 (port of `backend/app/calc_lab_ext.py`): chemistry of
//! soil and groundwater for concrete and steel, laboratory permeability, point load index,
//! relative density of sands and dispersivity.
//!
//! Same conventions as [`super::lab`]: one pure function per test, cleaned worksheet data in,
//! the shared result object out, with a `lab` object whose keys are the result fields of the
//! test. Every limit and formula names its source in the method line or the notes.

use super::lab::py::{self, dv, fail, ln, pw, sqrt};
use super::lab::{choice, mean, need_pos, opt_num, rf, rows, rv, water_viscosity};
use super::CalcFn;
use crate::calcbase::{
    axis, chart, float, int, item, num, opt, py_sum, rnd, s, series_xy, table, Calc, CalcResult,
    Data,
};
use serde_json::{Map, Value};
use std::f64::consts::PI;

pub const PRELIMINARY: &str =
    "Preliminary interpretation; to be checked by a geotechnical engineer.";

/// The calculations of this module by their Python qualified names.
pub fn registry() -> Vec<(&'static str, CalcFn)> {
    vec![
        ("calc_lab_ext.chemistry", chemistry as CalcFn),
        ("calc_lab_ext.permeability_lab", permeability_lab),
        ("calc_lab_ext.point_load", point_load),
        ("calc_lab_ext.relative_density", relative_density),
        ("calc_lab_ext.dispersivity", dispersivity),
    ]
}

fn lab_map(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// `list(dict.fromkeys(items))`.
fn unique(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for it in items {
        if !out.contains(&it) {
            out.push(it);
        }
    }
    out
}

// --------------------------------------------------------------------------- 05.19 chemistry

/// Mass ratio SO4 / BaSO4 = 0.4116 (gravimetric sulfate).
pub const SO4_PER_BASO4: f64 = 96.06 / 233.39;
/// mg Cl per equivalent, Standard Methods 4500-Cl⁻ B (argentometric).
pub const CL_MG_PER_MEQ: f64 = 35450.0;

/// ACI 318-19 Table 19.3.2.1 requirements of a sulfate exposure class (the same classes as
/// SNI 2847:2019, which adopts ACI 318-14).
pub struct SulfateRequirement {
    pub class: &'static str,
    pub wcm: Option<f64>,
    pub fc: f64,
    pub cement: &'static str,
    pub cacl2: &'static str,
}

pub const SULFATE_REQUIREMENTS: [SulfateRequirement; 4] = [
    SulfateRequirement {
        class: "S0",
        wcm: None,
        fc: 17.0,
        cement: "No restriction on the cement type (e.g. Type I, SNI 2049)",
        cacl2: "No restriction",
    },
    SulfateRequirement {
        class: "S1",
        wcm: Some(0.50),
        fc: 28.0,
        cement: "Type II (SNI 2049 / ASTM C150) or blended cement with moderate sulfate resistance (MS)",
        cacl2: "No restriction",
    },
    SulfateRequirement {
        class: "S2",
        wcm: Some(0.45),
        fc: 31.0,
        cement: "Type V (SNI 2049 / ASTM C150) or blended cement with high sulfate resistance (HS)",
        cacl2: "Not permitted",
    },
    SulfateRequirement {
        class: "S3",
        wcm: Some(0.45),
        fc: 31.0,
        cement: "Type V plus pozzolan or slag cement; or Type V with w/cm ≤ 0.40 and f'c ≥ 35 MPa (ACI 318-19 option 2)",
        cacl2: "Not permitted",
    },
];

/// Requirements of a chloride exposure class for reinforced concrete.
pub struct ChlorideRequirement {
    pub class: &'static str,
    pub wcm: Option<f64>,
    pub fc: f64,
    pub limit: &'static str,
}

pub const CHLORIDE_REQUIREMENTS: [ChlorideRequirement; 2] = [
    ChlorideRequirement {
        class: "C1",
        wcm: None,
        fc: 17.0,
        limit: "Water-soluble chloride in the concrete ≤ 0.30 % of cement (non-prestressed)",
    },
    ChlorideRequirement {
        class: "C2",
        wcm: Some(0.40),
        fc: 35.0,
        limit: "Water-soluble chloride in the concrete ≤ 0.15 % of cement (non-prestressed); cover per SNI 2847 / ACI 318 20.5",
    },
];

// FHWA-NHI-16-009 (driven piles) and AASHTO LRFD Art. 10.7.5: indicators of a corrosive site for steel.
pub const STEEL_PH: f64 = 5.5;
/// Ω·cm.
pub const STEEL_RESISTIVITY: f64 = 2000.0;
/// ppm (mg/kg in soil, mg/L in water).
pub const STEEL_CHLORIDE: f64 = 500.0;
/// ppm.
pub const STEEL_SULFATE: f64 = 2000.0;

/// ACI 318-19 Table 19.3.1.1: water-soluble SO4 in soil, percent by mass.
pub fn sulfate_class_soil(pct: f64) -> &'static str {
    if pct < 0.10 {
        "S0"
    } else if pct < 0.20 {
        "S1"
    } else if pct <= 2.00 {
        "S2"
    } else {
        "S3"
    }
}

/// ACI 318-19 Table 19.3.1.1: dissolved SO4 in water, ppm (mg/L).
pub fn sulfate_class_water(mg_l: f64) -> &'static str {
    if mg_l < 150.0 {
        "S0"
    } else if mg_l < 1500.0 {
        "S1"
    } else if mg_l <= 10000.0 {
        "S2"
    } else {
        "S3"
    }
}

/// After Edil (2003) and ASTM D4427: peat above 75 % organic content.
pub fn organic_class(pct: f64) -> &'static str {
    if pct < 2.0 {
        "Inorganic soil"
    } else if pct < 25.0 {
        "Soil with organic content"
    } else if pct <= 75.0 {
        "Organic soil"
    } else {
        "Peat"
    }
}

fn ph(value: Option<f64>) -> CalcResult<Option<f64>> {
    if let Some(v) = value {
        if !(0.0..=14.0).contains(&v) {
            return fail("pH must be between 0 and 14");
        }
    }
    Ok(value)
}

struct SoilRow {
    id: Value,
    ph: Option<f64>,
    so4: Option<f64>,
    cl: Option<f64>,
    res: Option<f64>,
}

struct WaterRow {
    id: Value,
    ph: Option<f64>,
    so4: Option<f64>,
    cl: Option<f64>,
}

/// `max(vals)` / `min(vals)` of the present values; `None` when there are none.
fn worst(vals: impl Iterator<Item = Option<f64>>, low: bool) -> Option<f64> {
    let v: Vec<f64> = vals.flatten().collect();
    if low {
        py::fmin(&v)
    } else {
        py::fmax(&v)
    }
}

/// 05.19 pH, sulfate, chloride, resistivity and organic content: sulfate exposure class, cement
/// and w/cm for concrete, corrosion of steel piles.
pub fn chemistry(data: &Data) -> CalcResult<Value> {
    let mut soil_rows: Vec<SoilRow> = Vec::new();
    for (i, row) in rows(data, "soil").into_iter().enumerate() {
        let i = i + 1;
        let mut so4 = num(row.get("so4_pct"));
        let (baso4, aliquot) = (num(row.get("baso4")), num(row.get("aliquot")));
        if so4.is_none() {
            if let Some(baso4) = baso4 {
                let aliquot = match aliquot {
                    Some(a) if a != 0.0 && a > 0.0 => a,
                    _ => return fail("Enter the dry soil mass of the sulfate aliquot"),
                };
                so4 = Some(baso4 * SO4_PER_BASO4 / aliquot * 100.0);
            }
        }
        let entry = SoilRow {
            id: py::v_or(row.get("specimen"), s(i.to_string())),
            ph: ph(num(row.get("ph")))?,
            so4,
            cl: num(row.get("cl")),
            res: num(row.get("resistivity")),
        };
        if entry.ph.is_none() && entry.so4.is_none() && entry.cl.is_none() && entry.res.is_none() {
            continue;
        }
        soil_rows.push(entry);
    }
    let mut water_rows: Vec<WaterRow> = Vec::new();
    for (i, row) in rows(data, "water").into_iter().enumerate() {
        let i = i + 1;
        let mut cl = num(row.get("cl"));
        let (titrant, sample) = (num(row.get("titrant")), num(row.get("sample_ml")));
        if cl.is_none() {
            if let Some(titrant) = titrant {
                let normality = num(row.get("normality"));
                let (normality, sample) = match (normality, sample) {
                    (Some(n), Some(sm)) if n != 0.0 && n > 0.0 && sm != 0.0 && sm > 0.0 => (n, sm),
                    _ => {
                        return fail(
                            "Enter the normality of the silver nitrate and the sample volume",
                        )
                    }
                };
                let blank = py::f_or(num(row.get("blank")), 0.0);
                if titrant < blank {
                    return fail("The titrant volume must not be less than the blank");
                }
                cl = Some((titrant - blank) * normality * CL_MG_PER_MEQ / sample);
            }
        }
        let entry = WaterRow {
            id: py::v_or(row.get("specimen"), s(i.to_string())),
            ph: ph(num(row.get("ph")))?,
            so4: num(row.get("so4")),
            cl,
        };
        if entry.ph.is_none() && entry.so4.is_none() && entry.cl.is_none() {
            continue;
        }
        water_rows.push(entry);
    }
    let mut loi_rows: Vec<(String, f64, f64, f64)> = Vec::new();
    for (i, row) in rows(data, "loi").into_iter().enumerate() {
        let i = i + 1;
        let (a, b, c) = (
            num(row.get("m_dish")),
            num(row.get("m_dry")),
            num(row.get("m_ash")),
        );
        if b.is_none() && c.is_none() {
            continue;
        }
        let (Some(a), Some(b), Some(c)) = (a, b, c) else {
            return fail("Enter the dish, the dish with oven-dry soil and the dish with ash");
        };
        if b <= a {
            return fail("The dish with oven-dry soil must weigh more than the dish");
        }
        if !(a <= c && c <= b) {
            return fail(
                "The dish with ash must weigh between the dish and the dish with oven-dry soil",
            );
        }
        let dish = py::py_str(&py::v_or(row.get("dish"), int(i as i64)));
        loi_rows.push((dish, b - a, c - a, (b - c) / (b - a) * 100.0));
    }
    if soil_rows.is_empty() && water_rows.is_empty() && loi_rows.is_empty() {
        return fail("Enter at least one soil or water determination");
    }
    let ph_soil = worst(soil_rows.iter().map(|r| r.ph), true);
    let ph_water = worst(water_rows.iter().map(|r| r.ph), true);
    let so4_soil = worst(soil_rows.iter().map(|r| r.so4), false);
    let so4_water = worst(water_rows.iter().map(|r| r.so4), false);
    let cl_soil = worst(soil_rows.iter().map(|r| r.cl), false);
    let cl_water = worst(water_rows.iter().map(|r| r.cl), false);
    let res = worst(soil_rows.iter().map(|r| r.res), true);
    if [so4_soil, cl_soil, so4_water, cl_water]
        .iter()
        .any(|v| v.is_some_and(|v| v < 0.0))
    {
        return fail("Sulfate and chloride values must not be negative");
    }
    if so4_soil.is_some_and(|v| v > 100.0) {
        return fail("Sulfate in soil is a percentage by mass (at most 100)");
    }
    if res.is_some_and(|v| v <= 0.0) {
        return fail("Resistivity must be greater than zero");
    }
    let seawater = py::truthy(data.get("seawater"));
    let mut notes: Vec<String> = Vec::new();

    // Sulfate exposure: the more severe of soil and water governs (ACI 318-19 19.3.1).
    let mut classes: Vec<&'static str> = Vec::new();
    if let Some(v) = so4_soil {
        classes.push(sulfate_class_soil(v));
    }
    if let Some(v) = so4_water {
        classes.push(sulfate_class_water(v));
    }
    if seawater {
        classes.push("S1");
        notes.push(
            "Seawater counts as sulfate class S1 at least (ACI 318-19 Table 19.3.1.1).".into(),
        );
    }
    let s_class: Option<&'static str> = classes.iter().copied().max();
    // Chloride: exposure class C2 when the ground or water carries more than the FHWA/AASHTO limit.
    let cls: Vec<f64> = [cl_soil, cl_water].into_iter().flatten().collect();
    let cl_max = py::fmax(&cls);
    let c_class = if seawater || cl_max.is_some_and(|v| v > STEEL_CHLORIDE) {
        Some("C2")
    } else if cl_max.is_some() {
        Some("C1")
    } else {
        None
    };

    let mut values = Vec::new();
    if ph_soil.is_some() {
        values.push(item("Soil pH (lowest)", rv(ph_soil, 1), ""));
    }
    if ph_water.is_some() {
        values.push(item("Groundwater pH (lowest)", rv(ph_water, 1), ""));
    }
    if so4_soil.is_some() {
        values.push(item("Sulfate in soil SO₄ (highest)", rv(so4_soil, 3), "%"));
    }
    if so4_water.is_some() {
        values.push(item(
            "Sulfate in water SO₄ (highest)",
            rv(so4_water, 0),
            "mg/L",
        ));
    }
    if cl_soil.is_some() {
        values.push(item(
            "Chloride in soil Cl (highest)",
            rv(cl_soil, 0),
            "mg/kg",
        ));
    }
    if cl_water.is_some() {
        values.push(item(
            "Chloride in water Cl (highest)",
            rv(cl_water, 0),
            "mg/L",
        ));
    }
    if res.is_some() {
        values.push(item("Resistivity (lowest)", rv(res, 0), "Ω·cm"));
    }

    let dash = || s("–");
    let mut req_rows: Vec<Vec<Value>> = Vec::new();
    let mut wcm: Option<f64> = None;
    let mut fc: Option<f64> = None;
    if let Some(sc) = s_class {
        let req = SULFATE_REQUIREMENTS
            .iter()
            .find(|r| r.class == sc)
            .unwrap_or(&SULFATE_REQUIREMENTS[0]);
        values.extend([
            item("Sulfate exposure class (ACI 318-19)", s(sc), ""),
            item("Sulfate exposure class (SNI 2847:2019)", s(sc), ""),
            item("Cement", s(req.cement), ""),
            item("Calcium chloride admixture", s(req.cacl2), ""),
        ]);
        wcm = req.wcm;
        fc = Some(req.fc);
        req_rows.push(vec![
            s("Sulfate"),
            s(sc),
            req.wcm.map_or_else(dash, float),
            float(req.fc),
            s(req.cement),
        ]);
        if sc == "S3" {
            notes.push("SNI 2847:2019 (ACI 318-14) gives only the first S3 option: Type V plus pozzolan or slag, w/cm ≤ 0.45, f'c ≥ 31 MPa.".into());
        }
    }
    if let Some(cc) = c_class {
        let creq = CHLORIDE_REQUIREMENTS
            .iter()
            .find(|r| r.class == cc)
            .unwrap_or(&CHLORIDE_REQUIREMENTS[0]);
        values.push(item(
            "Chloride exposure class (reinforced concrete)",
            s(cc),
            "",
        ));
        req_rows.push(vec![
            s("Chloride"),
            s(cc),
            creq.wcm.map_or_else(dash, float),
            float(creq.fc),
            s(creq.limit),
        ]);
        if let Some(cw) = creq.wcm {
            wcm = Some(match wcm {
                None => cw,
                Some(w) => py::min2(w, cw),
            });
        }
        fc = Some(match fc {
            None => creq.fc,
            Some(f) => py::max2(f, creq.fc),
        });
        if cc == "C2" {
            notes.push("Chloride above 500 ppm or seawater: treat reinforced concrete in contact with the ground as exposure class C2 (ACI 318-19 Table 19.3.2.1); engineer's judgement on the source of chlorides.".into());
        }
    }
    if s_class.is_some() || c_class.is_some() {
        values.push(item(
            "Maximum w/cm (governing)",
            wcm.map_or_else(|| s("No limit"), float),
            "",
        ));
        values.push(item("Minimum f'c (governing)", opt(fc), "MPa"));
    }

    // Steel piles: FHWA / AASHTO indicators.
    let phs: Vec<f64> = [ph_soil, ph_water].into_iter().flatten().collect();
    let ph_min = py::fmin(&phs);
    let mut so4_ppm: Vec<f64> = so4_soil.map(|v| v * 10000.0).into_iter().collect();
    so4_ppm.extend(so4_water);
    let so4_max_ppm = py::fmax(&so4_ppm);
    let mut criteria: Vec<(&str, &str, f64, bool)> = Vec::new();
    if let Some(v) = ph_min {
        criteria.push(("pH", "< 5.5", v, v < STEEL_PH));
    }
    if let Some(v) = res {
        criteria.push(("Resistivity (Ω·cm)", "< 2000", v, v < STEEL_RESISTIVITY));
    }
    if let Some(v) = cl_max {
        criteria.push(("Chloride (ppm)", "> 500", v, v > STEEL_CHLORIDE));
    }
    if let Some(v) = so4_max_ppm {
        criteria.push(("Sulfate (ppm)", "> 2000", v, v > STEEL_SULFATE));
    }
    let mut steel: Option<&str> = None;
    let mut tables = Vec::new();
    if !criteria.is_empty() {
        let hits = criteria.iter().filter(|c| c.3).count();
        steel = Some(if hits > 0 {
            "aggressive"
        } else {
            "not_aggressive"
        });
        values.push(item(
            "Steel piles",
            s(if hits > 0 {
                "Aggressive"
            } else {
                "Not aggressive"
            }),
            "",
        ));
        values.push(item(
            "Corrosion criteria met",
            s(format!("{hits} / {}", criteria.len())),
            "",
        ));
        if hits > 0 {
            notes.push("Ground aggressive to steel: allow for corrosion of steel piles (sacrificial thickness, coating or cathodic protection) per FHWA-NHI-16-009 and AASHTO LRFD 10.7.5.".into());
        }
        if criteria.len() < 4 {
            notes.push("Not every corrosion indicator was measured; test pH, resistivity, chloride and sulfate for a full check.".into());
        }
    }
    let organic = if loi_rows.is_empty() {
        None
    } else {
        mean(&loi_rows.iter().map(|r| Some(r.3)).collect::<Vec<_>>())
    };
    if let Some(org) = organic {
        values.push(item("Organic content (loss on ignition)", rf(org, 1), "%"));
        values.push(item("Organic class", s(organic_class(org)), ""));
        if ph_min.is_some_and(|p| (STEEL_PH..=8.5).contains(&p)) && org >= 25.0 {
            notes.push("pH 5.5–8.5 in soil with high organic content is also a corrosion indicator (AASHTO LRFD 10.7.5).".into());
        }
    }
    if ph_min.is_some_and(|p| p < STEEL_PH) {
        notes.push("pH below 5.5: acidic ground attacks concrete and steel; consider protection of buried concrete (ACI 201.2R).".into());
    }

    if !soil_rows.is_empty() {
        tables.push(table(
            "Soil determinations",
            &[
                "Specimen",
                "pH",
                "SO₄ (%)",
                "SO₄ (mg/kg)",
                "Cl (mg/kg)",
                "Resistivity (Ω·cm)",
            ],
            soil_rows
                .iter()
                .map(|r| {
                    vec![
                        r.id.clone(),
                        rv(r.ph, 1),
                        rv(r.so4, 3),
                        rv(r.so4.map(|v| v * 10000.0), 0),
                        rv(r.cl, 0),
                        rv(r.res, 0),
                    ]
                })
                .collect(),
            Some(&["Specimen", "pH", "SO₄ (%)", "Cl (mg/kg)"]),
            None,
        ));
    }
    if !water_rows.is_empty() {
        tables.push(table(
            "Water determinations",
            &["Specimen", "pH", "SO₄ (mg/L)", "Cl (mg/L)"],
            water_rows
                .iter()
                .map(|r| vec![r.id.clone(), rv(r.ph, 1), rv(r.so4, 0), rv(r.cl, 1)])
                .collect(),
            None,
            None,
        ));
    }
    if !loi_rows.is_empty() {
        tables.push(table(
            "Loss on ignition",
            &[
                "Dish",
                "Oven-dry soil (g)",
                "Ash (g)",
                "Organic content (%)",
            ],
            loi_rows
                .iter()
                .map(|(d, m, a, o)| vec![s(d.clone()), rf(*m, 2), rf(*a, 2), rf(*o, 1)])
                .collect(),
            Some(&["Dish", "Organic content (%)"]),
            None,
        ));
    }
    if !req_rows.is_empty() {
        tables.push(table(
            "Concrete requirements",
            &[
                "Exposure",
                "Class",
                "Maximum w/cm",
                "Minimum f'c (MPa)",
                "Cement or limit",
            ],
            req_rows,
            Some(&["Exposure", "Class", "Maximum w/cm", "Minimum f'c (MPa)"]),
            None,
        ));
    }
    if !criteria.is_empty() {
        tables.push(table(
            "Steel corrosion indicators (FHWA / AASHTO)",
            &["Indicator", "Aggressive when", "Measured", "Aggressive"],
            criteria
                .iter()
                .map(|(name, limit, value, hit)| {
                    vec![
                        s(*name),
                        s(*limit),
                        opt(rnd(Some(*value), 4)),
                        s(if *hit { "Yes" } else { "No" }),
                    ]
                })
                .collect(),
            Some(&["Indicator", "Measured", "Aggressive"]),
            None,
        ));
    }
    notes.extend([
        "The most severe soil or water value governs the exposure class (ACI 318-19 19.3.1)."
            .to_string(),
        "Water-soluble sulfate as SO₄ in percent of dry soil (ASTM C1580); 1 % = 10 000 mg/kg."
            .to_string(),
        PRELIMINARY.to_string(),
    ]);
    let mut summary = vec![
        item("Class", s_class.map_or(Value::Null, s), ""),
        item("pH", rv(ph_min, 1), ""),
    ];
    if let Some(st) = steel {
        summary.push(item(
            "Steel",
            s(if st == "aggressive" {
                "Aggressive"
            } else {
                "Not aggressive"
            }),
            "",
        ));
    }
    if let (Some(org), None) = (organic, s_class) {
        summary.push(item("Organic", rf(org, 1), "%"));
    }
    let method = if loi_rows.is_empty() {
        "ACI 318-19 / SNI 2847:2019 exposure classes; FHWA-NHI-16-009 / AASHTO LRFD corrosion indicators"
    } else {
        "ACI 318-19 / SNI 2847:2019 exposure classes; FHWA-NHI-16-009 / AASHTO LRFD corrosion indicators; ASTM D2974 loss on ignition"
    };
    Ok(Calc {
        summary,
        values,
        tables,
        charts: vec![],
        notes,
        method: method.into(),
        lab: Some(lab_map(vec![
            ("ph_soil", rv(ph_soil, 1)),
            ("ph_water", rv(ph_water, 1)),
            ("so4_soil", rv(so4_soil, 3)),
            ("so4_water", rv(so4_water, 0)),
            ("cl_soil", rv(cl_soil, 0)),
            ("cl_water", rv(cl_water, 1)),
            ("resistivity", rv(res, 0)),
            ("organic", rv(organic, 1)),
            ("exposure", s_class.map_or(Value::Null, s)),
            ("steel", steel.map_or(Value::Null, s)),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.20 permeability

/// Degree of permeability after Terzaghi & Peck (1967).
pub fn permeability_class(k_cm_s: f64) -> &'static str {
    if k_cm_s > 1e-1 {
        "High"
    } else if k_cm_s > 1e-3 {
        "Medium"
    } else if k_cm_s > 1e-5 {
        "Low"
    } else if k_cm_s > 1e-7 {
        "Very low"
    } else {
        "Practically impermeable"
    }
}

/// `f"{value:.2e}"`.
fn sci(value: f64) -> Value {
    s(py::fmt_e(value, 2))
}

struct Trial {
    n: i64,
    k_t: f64,
    temp: f64,
    k20: f64,
    i: f64,
    cols: [Value; 3],
}

/// 05.20 Constant- or falling-head permeability, corrected to 20 °C, mean of the trials.
pub fn permeability_lab(data: &Data) -> CalcResult<Value> {
    let method = choice(data, "method", "constant");
    let diameter = need_pos(data, "diameter", "Specimen diameter")?;
    let length = need_pos(data, "length", "Specimen length")?;
    let area = PI * pw(diameter, 2.0)? / 4.0;
    let eta20 = water_viscosity(20.0)?;
    let mut trials: Vec<Trial> = Vec::new();
    let columns: [&str; 8];
    let formula: &str;
    if method == "constant" {
        for (i, row) in rows(data, "constant_trials").into_iter().enumerate() {
            let (h, q, t) = (
                num(row.get("head")),
                num(row.get("volume")),
                num(row.get("time")),
            );
            if h.is_none() && q.is_none() && t.is_none() {
                continue;
            }
            let (h, q, t) = match (h, q, t) {
                (Some(h), Some(q), Some(t)) if h > 0.0 && q > 0.0 && t > 0.0 => (h, q, t),
                _ => return fail(
                    "Each constant-head trial needs a head, a volume and a time greater than zero",
                ),
            };
            let temp = num(row.get("temp")).unwrap_or(20.0);
            let k_t = q * length / (area * h * t);
            let k20 = k_t * water_viscosity(temp)? / eta20;
            trials.push(Trial {
                n: i as i64 + 1,
                k_t,
                temp,
                k20,
                i: h / length,
                cols: [rf(h, 1), rf(q, 1), rf(t, 0)],
            });
        }
        columns = [
            "Trial",
            "Head h (cm)",
            "Volume Q (cm³)",
            "Time t (s)",
            "Temperature (°C)",
            "Gradient i",
            "k at T (cm/s)",
            "k20 (cm/s)",
        ];
        formula = "k = Q·L / (A·h·t).";
    } else if method == "falling" {
        let d_pipe = need_pos(data, "standpipe", "Standpipe diameter")?;
        let a = PI * pw(d_pipe, 2.0)? / 4.0;
        for (i, row) in rows(data, "falling_trials").into_iter().enumerate() {
            let (h1, h2, t) = (num(row.get("h1")), num(row.get("h2")), num(row.get("time")));
            if h1.is_none() && h2.is_none() && t.is_none() {
                continue;
            }
            let (h1, h2, t) = match (h1, h2, t) {
                (Some(h1), Some(h2), Some(t)) if t != 0.0 && t > 0.0 => (h1, h2, t),
                _ => return fail("Each falling-head trial needs the initial head, the final head and a time greater than zero"),
            };
            if !(h1 > h2 && h2 > 0.0) {
                return fail("The final head must be lower than the initial head and above zero");
            }
            let temp = num(row.get("temp")).unwrap_or(20.0);
            let k_t = a * length / (area * t) * ln(h1 / h2)?;
            let k20 = k_t * water_viscosity(temp)? / eta20;
            trials.push(Trial {
                n: i as i64 + 1,
                k_t,
                temp,
                k20,
                i: (h1 + h2) / 2.0 / length,
                cols: [rf(h1, 1), rf(h2, 1), rf(t, 0)],
            });
        }
        columns = [
            "Trial",
            "Initial head h1 (cm)",
            "Final head h2 (cm)",
            "Time t (s)",
            "Temperature (°C)",
            "Gradient i",
            "k at T (cm/s)",
            "k20 (cm/s)",
        ];
        formula = "k = a·L / (A·t) · ln(h1/h2).";
    } else {
        return fail("Choose the test method");
    }
    if trials.is_empty() {
        return fail("Enter at least one trial");
    }
    let k20s: Vec<f64> = trials.iter().map(|t| t.k20).collect();
    let k20 = py_sum(&k20s) / trials.len() as f64;
    let mut notes = vec![
        formula.to_string(),
        "k20 = kT · ηT/η20, with the viscosity of water at the test temperature (ASTM D2434 / D5084).".to_string(),
        "Degree of permeability after Terzaghi & Peck (1967).".to_string(),
    ];
    if trials.len() > 1 && trials.iter().any(|t| (t.k20 - k20).abs() > 0.25 * k20) {
        notes.push("A trial differs from the mean by more than 25 %; ASTM D5084 asks for consistent trials before reporting.".into());
    }
    if trials.len() < 3 {
        notes.push("Run at least three trials (four for ASTM D5084) and report their mean.".into());
    }
    if method == "constant" {
        notes.push("Constant head suits coarse soils with less than 10 % fines (ASTM D2434); use falling head for fine soils.".into());
    }
    let mut values = vec![
        item("Coefficient of permeability k20", sci(k20), "cm/s"),
        item("k20", sci(k20 / 100.0), "m/s"),
        item("Degree of permeability", s(permeability_class(k20)), ""),
        item("Specimen area A", rf(area, 2), "cm²"),
        item("Trials", int(trials.len() as i64), ""),
    ];
    let mut e = None;
    let (dry, gs) = (opt_num(data, "dry_mass", None), opt_num(data, "gs", None));
    if let Some(dry) = dry.filter(|d| *d > 0.0) {
        let rho_d = dry / (area * length);
        values.push(item("Dry density ρd", rf(rho_d, 3), "g/cm³"));
        if let Some(gs) = gs {
            let ev = dv(gs, rho_d)? - 1.0;
            e = Some(ev);
            if ev <= 0.0 {
                return fail("The dry mass is too large for the specimen volume and Gs");
            }
            values.push(item("Void ratio e", rf(ev, 3), ""));
        }
    }
    let table_rows: Vec<Vec<Value>> = trials
        .iter()
        .map(|t| {
            let mut row = vec![int(t.n)];
            row.extend(t.cols.iter().cloned());
            row.extend([rf(t.temp, 1), rf(t.i, 2), sci(t.k_t), sci(t.k20)]);
            row
        })
        .collect();
    let tbl = table(
        "Trials",
        &columns,
        table_rows,
        Some(&["Trial", "Temperature (°C)", "k20 (cm/s)"]),
        None,
    );
    let pts: Vec<(f64, f64)> = trials.iter().map(|t| (t.n as f64, t.k20)).collect();
    let (first_n, last_n) = (trials[0].n as f64, trials[trials.len() - 1].n as f64);
    let ch = chart(
        "Coefficient of permeability per trial",
        axis("Trial", false, false),
        axis("k20 (cm/s)", true, false),
        vec![
            series_xy("k20", &pts, "points", false),
            series_xy("Mean", &[(first_n, k20), (last_n, k20)], "line", true),
        ],
    );
    let std = if method == "constant" {
        "ASTM D2434 constant head"
    } else {
        "Falling head, rigid or flexible wall (ASTM D5856 / D5084 method C)"
    };
    let k_rounded = py::fmt_e(k20, 3).parse::<f64>().unwrap_or(k20);
    Ok(Calc {
        summary: vec![item("k20", sci(k20), "cm/s")],
        values,
        tables: vec![tbl],
        charts: vec![ch],
        notes,
        method: std.into(),
        lab: Some(lab_map(vec![
            ("k", float(k_rounded)),
            ("e", rv(e, 3)),
            ("method", s(method.clone())),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.21 point load

/// Point load strength classification, ISRM (1985) after Broch & Franklin (1972).
pub fn is50_class(is50: f64) -> &'static str {
    for (limit, name) in [
        (0.03, "Extremely low"),
        (0.1, "Very low"),
        (0.3, "Low"),
        (1.0, "Medium"),
        (3.0, "High"),
        (10.0, "Very high"),
    ] {
        if is50 < limit {
            return name;
        }
    }
    "Extremely high"
}

/// ISRM (1981) grades R0 to R6 by uniaxial compressive strength.
pub fn ucs_class(ucs_mpa: f64) -> &'static str {
    for (limit, name) in [
        (1.0, "R0 – Extremely weak"),
        (5.0, "R1 – Very weak"),
        (25.0, "R2 – Weak"),
        (50.0, "R3 – Medium strong"),
        (100.0, "R4 – Strong"),
        (250.0, "R5 – Very strong"),
    ] {
        if ucs_mpa < limit {
            return name;
        }
    }
    "R6 – Extremely strong"
}

/// ASTM D5731 / ISRM (1985): drop the two highest and two lowest of 10 or more valid tests,
/// the highest and lowest of fewer (5 or more), then average. Returns (mean, values dropped).
pub fn trimmed_mean(values: &[f64]) -> CalcResult<(f64, i64)> {
    let mut ordered = values.to_vec();
    ordered.sort_by(|a, b| py::cmp_f(*a, *b));
    let n = ordered.len();
    let drop = if n >= 10 {
        2
    } else if n >= 5 {
        1
    } else {
        0
    };
    let kept = &ordered[drop..n - drop];
    if kept.is_empty() {
        return fail("division by zero");
    }
    Ok((py_sum(kept) / kept.len() as f64, 2 * drop as i64))
}

/// 05.21 Point load index Is(50) with size correction, estimated UCS and strength class of rock.
pub fn point_load(data: &Data) -> CalcResult<Value> {
    let k = py::f_or(opt_num(data, "k_factor", Some(22.0)), 22.0);
    if !(5.0..=60.0).contains(&k) {
        return fail("The conversion factor K must be between 5 and 60");
    }
    let mut rows_out: Vec<Vec<Value>> = Vec::new();
    let mut valid: Vec<f64> = Vec::new();
    let mut points: Vec<(f64, f64)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (i, row) in rows(data, "specimens").into_iter().enumerate() {
        let i = i as i64 + 1;
        let p = num(row.get("load"));
        let d = py::f_or_opt(num(row.get("d_failure")), num(row.get("d")));
        if p.is_none() && d.is_none() {
            continue;
        }
        let (p, d) = match (p, d) {
            (Some(p), Some(d)) if p > 0.0 && d > 0.0 => (p, d),
            _ => return fail("Each specimen needs the distance D and the failure load P"),
        };
        let kind = py::py_str(&py::v_or(row.get("type"), s("diametral")));
        let w = num(row.get("w"));
        let de2 = if kind == "diametral" {
            d * d
        } else {
            let w = match w {
                Some(w) if w != 0.0 && w > 0.0 => w,
                _ => return fail("Axial, block and lump tests need the width W"),
            };
            let de2 = 4.0 * w * d / PI;
            let ratio = d / w;
            if !(0.3..=1.0).contains(&ratio) {
                notes.push("D/W outside 0.3–1.0 for an axial, block or lump test (ASTM D5731); treat that result with care.".into());
            }
            de2
        };
        let de = sqrt(de2)?;
        let i_s = dv(p * 1000.0, de2)?; // MPa: N / mm²
        let f = pw(de / 50.0, 0.45)?;
        let is50 = f * i_s;
        let ok = py::py_str(&py::v_or(row.get("valid"), s("valid"))) == "valid";
        if ok {
            valid.push(is50);
            points.push((de, is50));
        }
        rows_out.push(vec![
            py::v_or(row.get("specimen"), int(i)),
            s(py::capitalize(&kind)),
            rf(d, 1),
            rv(w, 1),
            rf(de, 1),
            rf(p, 2),
            rf(i_s, 3),
            rf(f, 3),
            rf(is50, 3),
            s(if ok { "Yes" } else { "No" }),
        ]);
    }
    if rows_out.is_empty() {
        return fail("Enter at least one specimen");
    }
    if valid.is_empty() {
        return fail("No valid test: at least one specimen must fail through both loading points");
    }
    let (mean_v, dropped) = trimmed_mean(&valid)?;
    let ucs = k * mean_v;
    let values = vec![
        item("Point load index Is(50)", rf(mean_v, 2), "MPa"),
        item("Valid tests", int(valid.len() as i64), ""),
        item("Values left out of the mean", int(dropped), ""),
        item("Strength (ISRM 1985)", s(is50_class(mean_v)), ""),
        item("Conversion factor K", rf(k, 1), ""),
        item("Estimated UCS = K · Is(50)", rf(ucs, 1), "MPa"),
        item("Rock strength grade (ISRM 1981)", s(ucs_class(ucs)), ""),
    ];
    let mut notes = unique(notes);
    notes.extend([
        "Is = P / De²; De² = D² (diametral) or 4·W·D/π (axial, block, lump); Is(50) = (De/50)^0.45 · Is (ASTM D5731).".to_string(),
        "UCS from Is(50) is an estimate: K is about 20–25 for many rocks (ASTM D5731, ISRM 1985; 24 after Broch & Franklin 1972) and should be calibrated with UCS tests on the same rock.".to_string(),
    ]);
    if valid.len() < 10 {
        notes.push("ASTM D5731 asks for at least 10 valid tests per sample (more for anisotropic or variable rock).".into());
    }
    if points.iter().any(|(de, _)| (de - 50.0).abs() > 35.0) {
        notes.push("Size correction is most reliable for De between about 30 and 85 mm.".into());
    }
    let tbl = table(
        "Specimens",
        &[
            "Specimen",
            "Test",
            "D (mm)",
            "W (mm)",
            "De (mm)",
            "P (kN)",
            "Is (MPa)",
            "F",
            "Is(50) (MPa)",
            "Valid",
        ],
        rows_out,
        Some(&["Specimen", "Test", "Is(50) (MPa)", "Valid"]),
        None,
    );
    let xs: Vec<f64> = points.iter().map(|p| p.0).collect();
    let mean_line: Vec<(f64, f64)> = match (py::fmin(&xs), py::fmax(&xs)) {
        (Some(lo), Some(hi)) if xs.len() > 1 && hi > lo => vec![(lo, mean_v), (hi, mean_v)],
        _ => Vec::new(),
    };
    let ch = chart(
        "Point load index",
        axis("Equivalent diameter De (mm)", false, false),
        axis("Is(50) (MPa)", false, false),
        vec![
            series_xy("Is(50)", &points, "points", false),
            series_xy("Mean", &mean_line, "line", true),
        ],
    );
    Ok(Calc {
        summary: vec![
            item("Is(50)", rf(mean_v, 2), "MPa"),
            item("UCS", rf(ucs, 1), "MPa"),
        ],
        values,
        tables: vec![tbl],
        charts: vec![ch],
        notes,
        method: "ASTM D5731 point load strength index with size correction".into(),
        lab: Some(lab_map(vec![
            ("is50", rf(mean_v, 2)),
            ("ucs", rf(ucs, 1)),
            ("k_factor", rf(k, 1)),
            ("n", int(valid.len() as i64)),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.22 relative density

/// After Lambe & Whitman (1969), as in Das, Principles of Geotechnical Engineering.
pub fn density_class(dr: f64) -> &'static str {
    for (limit, name) in [
        (15.0, "Very loose"),
        (35.0, "Loose"),
        (65.0, "Medium dense"),
        (85.0, "Dense"),
    ] {
        if dr < limit {
            return name;
        }
    }
    "Very dense"
}

/// ASTM D4254 eq.: Dr = ρd,max (ρd − ρd,min) / (ρd (ρd,max − ρd,min)) × 100.
pub fn relative_density_value(rho: f64, rho_min: f64, rho_max: f64) -> CalcResult<f64> {
    Ok(dv(rho_max * (rho - rho_min), rho * (rho_max - rho_min))? * 100.0)
}

/// `min(max(x, 0), 100)`.
fn clamp_pct(x: f64) -> f64 {
    py::min2(py::max2(x, 0.0), 100.0)
}

/// 05.22 Minimum and maximum index density of sand and the relative density of a field or
/// specimen density (ASTM D4253 / D4254).
pub fn relative_density(data: &Data) -> CalcResult<Value> {
    let mut notes: Vec<String> = Vec::new();
    let vol = opt_num(data, "mold_volume", None);
    let mold = py::f_or(opt_num(data, "mold_mass", Some(0.0)), 0.0);
    let mut mins: Vec<f64> = Vec::new();
    for row in rows(data, "min_trials") {
        let Some(m) = num(row.get("m_total")) else {
            continue;
        };
        let vol = match vol {
            Some(v) if v != 0.0 && v > 0.0 => v,
            _ => return fail("Mold volume is required"),
        };
        if m <= mold {
            return fail("The mold with soil must weigh more than the mold");
        }
        mins.push((m - mold) / vol);
    }
    let mut maxs: Vec<f64> = Vec::new();
    let vol_max = py::f_or_opt(opt_num(data, "max_volume", None), vol);
    let area = opt_num(data, "mold_area", None);
    for row in rows(data, "max_trials") {
        let Some(m) = num(row.get("m_total")) else {
            continue;
        };
        let vol_max = match vol_max {
            Some(v) if v != 0.0 && v > 0.0 => v,
            _ => return fail("Mold volume is required"),
        };
        let settle = py::f_or(num(row.get("settlement")), 0.0);
        if settle != 0.0 && !py::ftruthy(area) {
            return fail("Enter the mold area to use the settlement of the surcharge plate");
        }
        let v = vol_max - py::f_or(area, 0.0) * settle / 10.0;
        if v <= 0.0 || m <= mold {
            return fail(
                "Check the mold mass, volume and settlement of the maximum density trials",
            );
        }
        maxs.push((m - mold) / v);
    }
    for trials in [&mins, &maxs] {
        if trials.len() > 1 {
            let spread = py::fmax(trials).unwrap_or(0.0) - py::fmin(trials).unwrap_or(0.0);
            if spread > 0.02 * (py_sum(trials) / trials.len() as f64) {
                notes.push(
                    "The density trials differ by more than 2 %; check the procedure.".into(),
                );
            }
        }
    }
    let as_opts = |v: &[f64]| v.iter().map(|x| Some(*x)).collect::<Vec<_>>();
    let rho_min = py::f_or_opt(
        opt_num(data, "rho_min_manual", None),
        if mins.is_empty() {
            None
        } else {
            mean(&as_opts(&mins))
        },
    );
    let rho_max = py::f_or_opt(
        opt_num(data, "rho_max_manual", None),
        if maxs.is_empty() {
            None
        } else {
            mean(&as_opts(&maxs))
        },
    );
    let (Some(rho_min), Some(rho_max)) = (rho_min, rho_max) else {
        return fail("Enter the minimum and maximum density trials, or the two densities directly");
    };
    if rho_max <= rho_min {
        return fail("The maximum index density must be greater than the minimum");
    }
    let gs = opt_num(data, "gs", None);
    let mut points: Vec<(String, f64)> = Vec::new();
    for (i, row) in rows(data, "field").into_iter().enumerate() {
        let mut rho = num(row.get("rho_d"));
        let gamma = num(row.get("gamma_d"));
        if rho.is_none() {
            if let Some(g) = gamma {
                rho = Some(g / 9.81);
            }
        }
        let Some(rho) = rho else {
            continue;
        };
        if rho <= 0.0 {
            return fail("The dry density must be greater than zero");
        }
        let name = py::py_str(&py::v_or(row.get("point"), int(i as i64 + 1)));
        points.push((name, rho));
    }
    let mut values = vec![
        item("Minimum index density ρd,min", rf(rho_min, 3), "g/cm³"),
        item("Maximum index density ρd,max", rf(rho_max, 3), "g/cm³"),
    ];
    let (mut e_min, mut e_max) = (None, None);
    if let Some(gs) = gs {
        let emax = dv(gs, rho_min)? - 1.0;
        let emin = dv(gs, rho_max)? - 1.0;
        e_max = Some(emax);
        e_min = Some(emin);
        values.push(item("Maximum void ratio emax", rf(emax, 3), ""));
        values.push(item("Minimum void ratio emin", rf(emin, 3), ""));
    }
    let mut table_rows: Vec<Vec<Value>> = Vec::new();
    let mut drs: Vec<f64> = Vec::new();
    for (name, rho) in &points {
        let dr = relative_density_value(*rho, rho_min, rho_max)?;
        drs.push(dr);
        let e = match gs {
            Some(g) => Some(dv(g, *rho)? - 1.0),
            None => None,
        };
        table_rows.push(vec![
            s(name.clone()),
            rf(*rho, 3),
            rv(e, 3),
            rf(dr, 1),
            s(density_class(clamp_pct(dr))),
        ]);
        if !(0.0..=100.0).contains(&dr) {
            notes.push("A dry density lies outside the index density range; check the field density or the index tests.".into());
        }
    }
    let mut tables = Vec::new();
    let mut dr_mean = None;
    if !drs.is_empty() {
        let dm = py_sum(&drs) / drs.len() as f64;
        dr_mean = Some(dm);
        let phi = 28.0 + 0.15 * clamp_pct(dm);
        values.push(item("Relative density Dr", rf(dm, 1), "%"));
        values.push(item("Density", s(density_class(clamp_pct(dm))), ""));
        values.push(item(
            "Friction angle φ' estimate (Meyerhof 1956)",
            rf(phi, 1),
            "°",
        ));
        tables.push(table(
            "Dry densities",
            &["Point", "ρd (g/cm³)", "e", "Dr (%)", "Density"],
            table_rows,
            Some(&["Point", "ρd (g/cm³)", "Dr (%)", "Density"]),
            None,
        ));
    } else {
        notes.push("Enter a field or specimen dry density to get the relative density.".into());
    }
    let mut trial_rows: Vec<Vec<Value>> = mins
        .iter()
        .enumerate()
        .map(|(i, v)| vec![s("Minimum"), int(i as i64 + 1), rf(*v, 3)])
        .collect();
    trial_rows.extend(
        maxs.iter()
            .enumerate()
            .map(|(i, v)| vec![s("Maximum"), int(i as i64 + 1), rf(*v, 3)]),
    );
    if !trial_rows.is_empty() {
        tables.insert(
            0,
            table(
                "Index density trials",
                &["Index density", "Trial", "ρd (g/cm³)"],
                trial_rows,
                None,
                None,
            ),
        );
    }
    let mut notes = unique(notes);
    notes.extend([
        "Dr = ρd,max (ρd − ρd,min) / (ρd (ρd,max − ρd,min)) = (emax − e) / (emax − emin) (ASTM D4254).".to_string(),
        "Index densities apply to free-draining cohesionless soils with at most 15 % fines (ASTM D4253).".to_string(),
        "Density classes after Lambe & Whitman (1969); φ' = 28° + 0.15 Dr after Meyerhof (1956), an estimate.".to_string(),
        PRELIMINARY.to_string(),
    ]);
    Ok(Calc {
        summary: vec![
            item("Dr", rv(dr_mean, 1), "%"),
            item("ρd,max", rf(rho_max, 3), "g/cm³"),
        ],
        values,
        tables,
        charts: vec![],
        notes,
        method: "ASTM D4253 / D4254 minimum and maximum index density".into(),
        lab: Some(lab_map(vec![
            ("dr", rv(dr_mean, 1)),
            ("rho_min", rf(rho_min, 3)),
            ("rho_max", rf(rho_max, 3)),
            ("e_min", rv(e_min, 3)),
            ("e_max", rv(e_max, 3)),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- 05.23 dispersivity

fn verdict_order(v: &str) -> f64 {
    match v {
        "intermediate" => 1.0,
        "dispersive" => 2.0,
        _ => 0.0,
    }
}

fn verdict_label(v: &str) -> &'static str {
    match v {
        "intermediate" => "Intermediate",
        "dispersive" => "Dispersive",
        _ => "Non-dispersive",
    }
}

fn crumb_verdict(grade: i64) -> &'static str {
    match grade {
        1 => "non_dispersive",
        2 => "intermediate",
        _ => "dispersive",
    }
}

fn crumb_label(grade: i64) -> &'static str {
    match grade {
        1 => "Grade 1 – non-dispersive",
        2 => "Grade 2 – intermediate",
        3 => "Grade 3 – dispersive",
        _ => "Grade 4 – highly dispersive",
    }
}

fn cloud_label(key: &str) -> &'static str {
    match key {
        "very_dark" => "Very dark",
        "dark" => "Dark",
        "moderately_dark" => "Moderately dark",
        "slightly_dark" => "Slightly dark",
        "barely_visible" => "Barely visible",
        "clear" => "Perfectly clear",
        _ => "",
    }
}

/// Verdict of a pinhole class (ASTM D4647), `None` for an unknown class.
pub fn pinhole_verdict(class: &str) -> Option<&'static str> {
    match class {
        "D1" | "D2" => Some("dispersive"),
        "ND4" | "ND3" => Some("intermediate"),
        "ND2" | "ND1" => Some("non_dispersive"),
        _ => None,
    }
}

/// Double hydrometer percent dispersion after Sherard, Dunnigan & Decker (1976).
pub fn dispersion_verdict(pct: f64) -> &'static str {
    if pct > 50.0 {
        "dispersive"
    } else if pct >= 30.0 {
        "intermediate"
    } else {
        "non_dispersive"
    }
}

/// 05.23 Crumb, pinhole and double hydrometer results: dispersive, intermediate or
/// non-dispersive clay.
pub fn dispersivity(data: &Data) -> CalcResult<Value> {
    let mut indicators: Vec<(&'static str, String, &'static str)> = Vec::new(); // test, result, verdict
    let mut tables = Vec::new();
    let mut charts = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut crumb_rows: Vec<Vec<Value>> = Vec::new();
    let mut grades: Vec<i64> = Vec::new();
    for (i, row) in rows(data, "crumbs").into_iter().enumerate() {
        let readings: Vec<Option<f64>> = ["g_2min", "g_1h", "g_6h"]
            .iter()
            .map(|k| num(row.get(*k)))
            .collect();
        let given = readings
            .iter()
            .flatten()
            .map(|v| py::py_int(*v))
            .collect::<CalcResult<Vec<i64>>>()?;
        if given.is_empty() {
            continue;
        }
        if given.iter().any(|g| !(1..=4).contains(g)) {
            return fail("Crumb grades are 1 to 4");
        }
        let grade = given.iter().copied().max().unwrap_or(1);
        grades.push(grade);
        let mut r = vec![py::v_or(row.get("specimen"), int(i as i64 + 1))];
        for v in &readings {
            r.push(match v {
                Some(v) => int(py::py_int(*v)?),
                None => Value::Null,
            });
        }
        r.push(int(grade));
        crumb_rows.push(r);
    }
    let crumb_grade = grades.iter().copied().max();
    if let Some(g) = crumb_grade {
        indicators.push((
            "Crumb test (ASTM D6572)",
            crumb_label(g).to_string(),
            crumb_verdict(g),
        ));
        tables.push(table(
            "Crumb test",
            &["Specimen", "2 min", "1 h", "6 h", "Grade"],
            crumb_rows,
            None,
            None,
        ));
        notes.push("Crumb test: the highest grade observed governs (conservative).".into());
    }
    let mut flow_pts: Vec<(f64, f64)> = Vec::new();
    let mut pin_rows: Vec<Vec<Value>> = Vec::new();
    for row in rows(data, "pinhole") {
        let (head, vol, secs) = (
            num(row.get("head")),
            num(row.get("volume")),
            num(row.get("time")),
        );
        let Some(head) = head else {
            continue;
        };
        let rate = match (vol, secs) {
            (Some(v), Some(sec)) if sec != 0.0 => Some(v / sec),
            _ => None,
        };
        if let Some(r) = rate {
            flow_pts.push((head, r));
        }
        let cloud = py::py_str(&py::v_or(row.get("cloudiness"), s("")));
        pin_rows.push(vec![
            rf(head, 0),
            rv(vol, 1),
            rv(secs, 0),
            rv(rate, 2),
            s(cloud_label(&cloud)),
        ]);
    }
    let has_pin_rows = !pin_rows.is_empty();
    if has_pin_rows {
        tables.push(table(
            "Pinhole readings",
            &[
                "Head (mm)",
                "Volume (mL)",
                "Time (s)",
                "Flow rate (mL/s)",
                "Effluent",
            ],
            pin_rows,
            Some(&["Head (mm)", "Flow rate (mL/s)", "Effluent"]),
            None,
        ));
    }
    if flow_pts.len() > 1 {
        charts.push(chart(
            "Pinhole flow rate",
            axis("Head (mm)", false, false),
            axis("Flow rate (mL/s)", false, false),
            vec![series_xy("Flow rate", &flow_pts, "both", false)],
        ));
    }
    let pin_class = py::py_str(&py::v_or(data.get("pinhole_class"), s("")));
    if !pin_class.is_empty() {
        let Some(v) = pinhole_verdict(&pin_class) else {
            return fail("Choose a pinhole class D1, D2, ND4, ND3, ND2 or ND1");
        };
        indicators.push(("Pinhole test (ASTM D4647)", pin_class.clone(), v));
    } else if has_pin_rows {
        notes.push("Choose the pinhole class from the ASTM D4647 criteria (flow rate, effluent and final hole size).".into());
    }
    let (without, with_disp) = (
        opt_num(data, "finer_without", None),
        opt_num(data, "finer_with", None),
    );
    let mut pct = None;
    if let (Some(without), Some(with_disp)) = (without, with_disp) {
        if with_disp <= 0.0 {
            return fail("Percent finer with dispersant must be greater than zero");
        }
        let p = without / with_disp * 100.0;
        pct = Some(p);
        let Some(shown) = super::lab::rd(Some(p), 0) else {
            return fail(py::NOT_CALCULABLE);
        };
        indicators.push((
            "Double hydrometer (ASTM D4221)",
            format!("{} %", crate::calcbase::fmt_g(shown)),
            dispersion_verdict(p),
        ));
    }
    if indicators.is_empty() {
        return fail("Enter crumb grades, the pinhole class or the double hydrometer results");
    }
    let orders: Vec<f64> = indicators.iter().map(|i| verdict_order(i.2)).collect();
    let verdict = indicators[py::argmax(&orders).unwrap_or(0)].2;
    tables.insert(
        0,
        table(
            "Indicators",
            &["Test", "Result", "Classification"],
            indicators
                .iter()
                .map(|(a, b, v)| vec![s(*a), s(b.clone()), s(verdict_label(v))])
                .collect(),
            None,
            None,
        ),
    );
    let mut values = vec![item("Dispersivity", s(verdict_label(verdict)), "")];
    if let Some(g) = crumb_grade {
        values.push(item("Crumb grade", int(g), ""));
    }
    if !pin_class.is_empty() {
        values.push(item("Pinhole class", s(pin_class.clone()), ""));
        let hole = opt_num(data, "hole_mm", None);
        if hole.is_some() {
            values.push(item("Final pinhole diameter", rv(hole, 1), "mm"));
        }
    }
    if pct.is_some() {
        values.push(item("Percent dispersion", rv(pct, 0), "%"));
    }
    notes.extend([
        "The most dispersive indicator governs: one dispersive result is enough to treat the soil as dispersive (Sherard et al. 1976; USBR practice).".to_string(),
        "Pinhole classes: D1, D2 dispersive; ND4, ND3 slightly to moderately dispersive; ND2, ND1 non-dispersive (ASTM D4647).".to_string(),
        "Percent dispersion: above 50 % dispersive, 30–50 % intermediate, below 30 % non-dispersive (Sherard et al. 1976).".to_string(),
    ]);
    if verdict != "non_dispersive" {
        notes.push("Dispersive or intermediate soil erodes in still water: protect embankments, dam cores and culverts (filters, lime or gypsum treatment) and have the design checked by a geotechnical engineer.".into());
    }
    Ok(Calc {
        summary: vec![item("Dispersivity", s(verdict_label(verdict)), "")],
        values,
        tables,
        charts,
        notes,
        method: "ASTM D6572 crumb, ASTM D4647 pinhole and ASTM D4221 double hydrometer".into(),
        lab: Some(lab_map(vec![
            ("crumb_grade", crumb_grade.map_or(Value::Null, int)),
            (
                "pinhole_class",
                if pin_class.is_empty() {
                    Value::Null
                } else {
                    s(pin_class)
                },
            ),
            ("dispersion_pct", rv(pct, 0)),
            ("verdict", s(verdict)),
        ])),
    }
    .to_value())
}

// --------------------------------------------------------------------------- engineering hooks

/// Pile note for a sulfate exposure class S1–S3.
pub fn pile_sulfate_note(class: &str) -> Option<&'static str> {
    match class {
        "S1" => Some("Laboratory chemistry: sulfate exposure class S1 for concrete piles: Type II cement, w/cm ≤ 0.50, f'c ≥ 28 MPa (ACI 318-19 / SNI 2847:2019)."),
        "S2" => Some("Laboratory chemistry: sulfate exposure class S2 for concrete piles: Type V cement, w/cm ≤ 0.45, f'c ≥ 31 MPa (ACI 318-19 / SNI 2847:2019)."),
        "S3" => Some("Laboratory chemistry: sulfate exposure class S3 for concrete piles: Type V cement with pozzolan or slag, w/cm ≤ 0.45, f'c ≥ 31 MPa (ACI 318-19 / SNI 2847:2019)."),
        _ => None,
    }
}

pub const PILE_STEEL_NOTE: &str = "Laboratory chemistry: the ground is aggressive to steel; allow for corrosion of steel piles (FHWA-NHI-16-009, AASHTO LRFD 10.7.5).";

/// Notes for a pile analysis from the finished chemistry lab test records of its borehole
/// (worst sulfate class governs). `tests` are lab test records (`test_type`, `results`).
pub fn pile_notes(tests: &[Value]) -> Vec<String> {
    let empty = Map::new();
    let chem: Vec<&Map<String, Value>> = tests
        .iter()
        .filter(|t| t.get("test_type").and_then(Value::as_str) == Some("chemistry"))
        .map(|t| match t.get("results") {
            Some(Value::Object(r)) => r,
            _ => &empty,
        })
        .collect();
    let mut classes: Vec<&str> = chem
        .iter()
        .filter_map(|r| r.get("exposure").and_then(Value::as_str))
        .filter(|c| pile_sulfate_note(c).is_some())
        .collect();
    classes.sort_unstable();
    classes.dedup();
    let mut out: Vec<String> = classes
        .last()
        .and_then(|c| pile_sulfate_note(c))
        .map(|n| vec![n.to_string()])
        .unwrap_or_default();
    if chem
        .iter()
        .any(|r| r.get("steel").and_then(Value::as_str) == Some("aggressive"))
    {
        out.push(PILE_STEEL_NOTE.to_string());
    }
    out
}
