//! Preliminary geotechnical calculations (port of `backend/app/engineering.py`).
//!
//! SI units throughout: lengths in m, stresses in kPa, unit weights in kN/m3, forces in kN.
//!
//! Every public function validates its inputs and fails with the same short English message as
//! the Python module (`ValueError` there, [`CalcError`] here). Results are JSON objects with the
//! Python keys in the Python order; a "method" string and a "notes" list are always included.
//!
//! Scalar inputs are `f64` (the analysis runner always converts them to floats first; NaN and
//! infinity are rejected with "<name> must be a finite number"). List inputs (`spt`, `layers`)
//! are the raw JSON values, checked item by item as Python does ("layers[0].gamma must be a
//! number" for a string, and so on).

use serde_json::{json, Map, Value};

use super::util::{pmax, pmin, pw, py_strip, radians, unique};
use crate::calcbase::{float, fmt_g, int, opt, py_round, py_sum, CalcError, CalcResult};

/// Unit weight of water, kN/m3.
pub const GAMMA_W: f64 = 9.81;
/// Atmospheric pressure, kPa.
pub const PA: f64 = 101.325;
pub const PRELIMINARY_NOTE: &str =
    "Preliminary estimate only; results must be checked by a qualified geotechnical engineer.";
const TOL: f64 = 1e-9;
/// Deepest SPT or layer boundary accepted, the same limit as the borehole depth data. The
/// Python module has no limit: a layer base of 1e12 m in a settlement request makes it build
/// that many 1 m sublayers and the request never finishes.
pub const MAX_DEPTH_M: f64 = 1000.0;

const CLAY_SYMBOLS: [&str; 5] = ["CL", "CH", "OL", "OH", "PT"];

fn fail<T>(message: String) -> CalcResult<T> {
    Err(CalcError(message))
}

// --------------------------------------------------------------------------- validation helpers

/// Limits of `_num`.
#[derive(Clone, Copy, Default)]
struct Lim {
    min: Option<f64>,
    max: Option<f64>,
    excl: bool,
}

fn at_least(min: f64) -> Lim {
    Lim {
        min: Some(min),
        max: None,
        excl: false,
    }
}

fn above(min: f64) -> Lim {
    Lim {
        min: Some(min),
        max: None,
        excl: true,
    }
}

fn between(min: f64, max: f64) -> Lim {
    Lim {
        min: Some(min),
        max: Some(max),
        excl: false,
    }
}

/// `_num` for a value that is already a float.
fn num_f(name: &str, x: f64, lim: Lim) -> CalcResult<f64> {
    if !x.is_finite() {
        return fail(format!("{name} must be a finite number"));
    }
    if let Some(min) = lim.min {
        if lim.excl && x <= min {
            return fail(format!("{name} must be greater than {}", fmt_g(min)));
        }
        if !lim.excl && x < min {
            return fail(format!("{name} must be at least {}", fmt_g(min)));
        }
    }
    if let Some(max) = lim.max {
        if x > max {
            return fail(format!("{name} must be at most {}", fmt_g(max)));
        }
    }
    Ok(x)
}

/// `_num` for a JSON value: only numbers are accepted (not strings, not booleans).
fn num_v(name: &str, value: Option<&Value>, lim: Lim) -> CalcResult<f64> {
    match value {
        Some(Value::Number(n)) => num_f(name, n.as_f64().unwrap_or(f64::NAN), lim),
        _ => fail(format!("{name} must be a number")),
    }
}

/// `_r`: Python `round(value, digits)`, with -0.0 turned into 0.0.
fn r(value: f64, digits: i32) -> f64 {
    let out = py_round(value, digits);
    if out == 0.0 {
        0.0
    } else {
        out
    }
}

/// `_r` as a JSON float.
fn rv(value: f64, digits: i32) -> Value {
    float(r(value, digits))
}

/// `_r` of an optional value as JSON.
fn rv_opt(value: Option<f64>, digits: i32) -> Value {
    value.map_or(Value::Null, |v| rv(v, digits))
}

/// `value.get(key)`, with JSON null read as missing (`dict.get(key) is None`).
fn get<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    row.get(key).filter(|v| !v.is_null())
}

/// `_uscs`: normalise a USCS group symbol (" sp-sm " -> "SP-SM").
fn uscs_of(value: Option<&Value>) -> CalcResult<String> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(normalise_uscs(s)),
        Some(_) => fail("uscs must be a string".into()),
    }
}

fn normalise_uscs(text: &str) -> String {
    py_strip(text)
        .to_uppercase()
        .replace(' ', "")
        .replace('/', "-")
}

/// `_parse_spt`: `[{"depth": m, "n": blows}]` validated and sorted by depth.
fn parse_spt(spt: &Value) -> CalcResult<Vec<(f64, f64)>> {
    let rows = match spt {
        Value::Array(rows) if !rows.is_empty() => rows,
        _ => return fail("spt must be a non-empty list".into()),
    };
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let Some(row) = row.as_object() else {
            return fail(format!("spt[{i}] must be an object with depth and n"));
        };
        let depth = num_v(
            &format!("spt[{i}].depth"),
            row.get("depth"),
            between(0.0, MAX_DEPTH_M),
        )?;
        let n = num_v(&format!("spt[{i}].n"), row.get("n"), at_least(0.0))?;
        out.push((depth, n));
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for pair in out.windows(2) {
        if (pair[0].0 - pair[1].0).abs() < TOL {
            return fail(format!("duplicate SPT depth {} m", fmt_g(pair[0].0)));
        }
    }
    Ok(out)
}

/// One validated layer: its bounds, its position in the input and the input row itself.
struct Layer<'a> {
    top: f64,
    base: f64,
    index: usize,
    row: &'a Map<String, Value>,
}

/// `_parse_layer_bounds`: top/base of each layer checked, sorted by top.
fn parse_layer_bounds(layers: &Value) -> CalcResult<Vec<Layer<'_>>> {
    let rows = match layers {
        Value::Array(rows) if !rows.is_empty() => rows,
        _ => return fail("layers must be a non-empty list".into()),
    };
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let Some(row) = row.as_object() else {
            return fail(format!("layers[{i}] must be an object"));
        };
        let top = num_v(
            &format!("layers[{i}].top"),
            row.get("top"),
            between(0.0, MAX_DEPTH_M),
        )?;
        let base = num_v(
            &format!("layers[{i}].base"),
            row.get("base"),
            between(0.0, MAX_DEPTH_M),
        )?;
        if base <= top {
            return fail(format!("layers[{i}]: base must be deeper than top"));
        }
        out.push(Layer {
            top,
            base,
            index: i,
            row,
        });
    }
    out.sort_by(|a, b| {
        a.top
            .partial_cmp(&b.top)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(out)
}

/// `_check_continuous`: from 0 m, with no gaps or overlaps.
fn check_continuous(layers: &[Layer<'_>]) -> CalcResult<()> {
    if layers[0].top.abs() > 1e-6 {
        return fail("layers must start at the ground surface (top = 0 m)".into());
    }
    for pair in layers.windows(2) {
        if (pair[0].base - pair[1].top).abs() > 1e-6 {
            return fail("layers must be continuous with no gaps or overlaps".into());
        }
    }
    Ok(())
}

/// `_layer_at`: the layer containing depth z (top <= z < base; the deepest base belongs to the
/// last layer).
fn layer_at<'l, 'a>(layers: &'l [Layer<'a>], z: f64) -> Option<&'l Layer<'a>> {
    for layer in layers {
        if layer.top - TOL <= z && z < layer.base - TOL {
            return Some(layer);
        }
    }
    let mut last = &layers[0];
    for layer in &layers[1..] {
        if layer.base > last.base {
            last = layer;
        }
    }
    ((z - last.base).abs() <= 1e-6).then_some(last)
}

/// `_vertical_stress`: total stress, pore pressure and effective stress at depth z.
/// `layers` are (top, base, gamma, gamma_sat), continuous from 0 m.
fn vertical_stress(
    layers: &[(f64, f64, f64, f64)],
    z: f64,
    gw_depth: Option<f64>,
) -> CalcResult<(f64, f64, f64)> {
    let deepest = layers.last().map_or(0.0, |l| l.1);
    if z > deepest + 1e-6 {
        return fail(format!("depth {} m is below the deepest layer", fmt_g(z)));
    }
    let gw = gw_depth.unwrap_or(f64::INFINITY);
    let mut sigma = 0.0;
    for &(top, base, gamma, gamma_sat) in layers {
        let (seg_top, seg_bot) = (top, pmin(base, z));
        if seg_bot <= seg_top {
            continue;
        }
        let dry = pmax(0.0, pmin(seg_bot, gw) - seg_top);
        let wet = pmax(0.0, seg_bot - pmax(seg_top, gw));
        sigma += gamma * dry + gamma_sat * wet;
    }
    let u = GAMMA_W * pmax(0.0, z - gw);
    Ok((sigma, u, sigma - u))
}

// --------------------------------------------------------------------------- A) bearing capacity

/// Bearing capacity factors (Vesic).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BcFactors {
    pub nc: f64,
    pub nq: f64,
    pub ngamma: f64,
}

impl BcFactors {
    /// `{"Nc": .., "Nq": .., "Ngamma": ..}` as Python returns it.
    pub fn to_value(&self) -> Value {
        json!({"Nc": float(self.nc), "Nq": float(self.nq), "Ngamma": float(self.ngamma)})
    }
}

/// `bearing_capacity_factors`: Nc, Nq and Ngamma (Vesic) for a friction angle of 0-50 degrees.
pub fn bearing_capacity_factors(phi_deg: f64) -> CalcResult<BcFactors> {
    let phi_deg = num_f("phi_deg", phi_deg, between(0.0, 50.0))?;
    if phi_deg == 0.0 {
        return Ok(BcFactors {
            nc: 5.14,
            nq: 1.0,
            ngamma: 0.0,
        });
    }
    let phi = radians(phi_deg);
    let nq =
        (std::f64::consts::PI * phi.tan()).exp() * pw(radians(45.0 + phi_deg / 2.0).tan(), 2.0);
    let nc = (nq - 1.0) / phi.tan();
    let ng = 2.0 * (nq + 1.0) * phi.tan();
    Ok(BcFactors { nc, nq, ngamma: ng })
}

/// Inputs of [`bearing_capacity_shallow`] (Python keyword arguments; `fs` defaults to 3.0 there).
#[derive(Debug, Clone, Copy)]
pub struct BearingArgs {
    pub b: f64,
    /// `None` is a strip footing.
    pub l: Option<f64>,
    pub df: f64,
    pub c: f64,
    pub phi_deg: f64,
    pub gamma: f64,
    pub gw_depth: Option<f64>,
    pub gamma_sat: Option<f64>,
    pub fs: f64,
}

/// `bearing_capacity_shallow`: ultimate and allowable bearing capacity of a shallow footing
/// (general equation: Vesic Ngamma, De Beer shape factors, Hansen depth factors).
pub fn bearing_capacity_shallow(a: &BearingArgs) -> CalcResult<Value> {
    let b = num_f("B", a.b, above(0.0))?;
    let l = match a.l {
        Some(l) => {
            let l = num_f("L", l, above(0.0))?;
            if l < b - TOL {
                return fail("L must be at least B (B is the shorter side)".into());
            }
            Some(l)
        }
        None => None,
    };
    let df = num_f("Df", a.df, at_least(0.0))?;
    let c = num_f("c", a.c, at_least(0.0))?;
    let phi_deg = num_f("phi_deg", a.phi_deg, between(0.0, 50.0))?;
    let gamma = num_f("gamma", a.gamma, above(0.0))?;
    let gw_depth = match a.gw_depth {
        Some(g) => Some(num_f("gw_depth", g, at_least(0.0))?),
        None => None,
    };
    let gamma_sat_used = match a.gamma_sat {
        None => gamma + 1.0,
        Some(g) => num_f("gamma_sat", g, above(GAMMA_W))?,
    };
    if gamma_sat_used <= GAMMA_W {
        return fail("gamma_sat must be greater than the unit weight of water (9.81)".into());
    }
    let fs = num_f("fs", a.fs, at_least(1.0))?;
    if c == 0.0 && phi_deg == 0.0 {
        return fail("c and phi_deg cannot both be zero".into());
    }

    let mut notes: Vec<String> = Vec::new();
    let phi = radians(phi_deg);
    let tan_phi = phi.tan();
    let f = bearing_capacity_factors(phi_deg)?;
    let (nc, nq, ng) = (f.nc, f.nq, f.ngamma);

    let b_over_l = l.map_or(0.0, |l| b / l);
    let sc = 1.0 + b_over_l * (nq / nc);
    let sq = 1.0 + b_over_l * tan_phi;
    let sg = pmax(0.6, 1.0 - 0.4 * b_over_l);

    let ratio = df / b;
    let k = if ratio <= 1.0 { ratio } else { ratio.atan() };
    if ratio > 1.0 {
        notes.push("Df/B > 1: depth factors use k = arctan(Df/B).".into());
    }
    let dq = 1.0 + 2.0 * tan_phi * pw(1.0 - phi.sin(), 2.0) * k;
    let dc = if phi_deg == 0.0 {
        1.0 + 0.4 * k
    } else {
        dq - (1.0 - dq) / (nc * tan_phi)
    };
    let dg = 1.0;

    let gamma_sub = gamma_sat_used - GAMMA_W;
    let q = match gw_depth {
        Some(gw) if gw < df => gamma * gw + gamma_sub * (df - gw),
        _ => gamma * df,
    };
    let gamma_eff = match gw_depth {
        None => gamma,
        Some(gw) if gw >= df + b => gamma,
        Some(gw) if gw <= df => gamma_sub,
        Some(gw) => gamma_sub + (gw - df) / b * (gamma - gamma_sub),
    };
    if let Some(gw) = gw_depth {
        if gw < df + b {
            notes.push("Groundwater within depth Df + B: effective unit weight reduced.".into());
            if a.gamma_sat.is_none() {
                notes.push("gamma_sat not given; gamma + 1 kN/m3 assumed.".into());
            }
        }
    }

    let term_c = c * nc * sc * dc;
    let term_q = q * nq * sq * dq;
    let term_g = 0.5 * gamma_eff * b * ng * sg * dg;
    let qu = term_c + term_q + term_g;

    if phi_deg == 0.0 {
        notes.push("phi = 0: undrained (total stress) analysis, Nc = 5.14, Ngamma = 0.".into());
    } else if c > 0.0 {
        notes.push("c-phi soil: check drained and undrained conditions separately.".into());
    }
    if phi_deg > 40.0 {
        notes.push(
            "phi > 40 degrees: factors are very sensitive to phi; confirm phi by testing.".into(),
        );
    }
    if 0.0 < phi_deg && phi_deg < 28.0 && c == 0.0 {
        notes.push(
            "Loose granular soil: local or punching shear may govern; settlement likely controls."
                .into(),
        );
    }
    notes.push("Vertical centric load on level ground assumed; no inclination, eccentricity, base or slope factors.".into());
    notes
        .push("Settlement is not checked; allowable pressure may be limited by settlement.".into());
    notes.push(PRELIMINARY_NOTE.into());

    let footing = match l {
        None => "strip",
        Some(l) if (l - b).abs() < TOL => "square",
        Some(_) => "rectangular",
    };
    Ok(json!({
        "method": "General bearing capacity equation (Meyerhof/Vesic form): Vesic Ngamma, De Beer shape factors, Hansen depth factors",
        "factors": {
            "Nc": rv(nc, 3),
            "Nq": rv(nq, 3),
            "Ngamma": rv(ng, 3),
            "shape": {"sc": rv(sc, 3), "sq": rv(sq, 3), "sgamma": rv(sg, 3)},
            "depth": {"dc": rv(dc, 3), "dq": rv(dq, 3), "dgamma": rv(dg, 3), "k": rv(k, 3)},
        },
        "q_overburden": rv(q, 1),
        "gamma_eff": rv(gamma_eff, 2),
        "terms": {"cohesion": rv(term_c, 1), "overburden": rv(term_q, 1), "self_weight": rv(term_g, 1)},
        "qu": rv(qu, 1),
        "q_allow": rv(qu / fs, 1),
        "q_net_allow": rv((qu - q) / fs, 1),
        "units": {"stress": "kPa", "unit_weight": "kN/m3", "length": "m"},
        "inputs": {
            "B": float(b),
            "L": opt(l),
            "footing": footing,
            "Df": float(df),
            "c": float(c),
            "phi_deg": float(phi_deg),
            "gamma": float(gamma),
            "gamma_sat": rv(gamma_sat_used, 3),
            "gw_depth": opt(gw_depth),
            "fs": float(fs),
        },
        "notes": unique(&notes),
    }))
}

// --------------------------------------------------------------------------- B) Decourt piles

const N_SHAFT_MIN: f64 = 3.0;
const N_SHAFT_MAX: f64 = 50.0;
const N_TIP_MAX: f64 = 50.0;

fn decourt_k(class: &str) -> f64 {
    match class {
        "clayey_silt" => 200.0,
        "sandy_silt" => 250.0,
        "sand" => 400.0,
        _ => 120.0,
    }
}

fn bored_alpha(class: &str) -> f64 {
    match class {
        "clayey_silt" | "sandy_silt" => 0.60,
        "sand" => 0.50,
        _ => 0.85,
    }
}

fn bored_beta(class: &str) -> f64 {
    match class {
        "clayey_silt" | "sandy_silt" => 0.65,
        "sand" => 0.50,
        _ => 0.80,
    }
}

/// `decourt_soil_class`: Decourt soil class of a USCS symbol, `None` when not recognised.
///
/// CL, CH, OL, OH, PT (and dual symbols starting with C) -> clay; ML -> sandy_silt;
/// MH -> clayey_silt; two-letter symbols starting with S or G -> sand.
pub fn decourt_soil_class(uscs: Option<&str>) -> Option<&'static str> {
    let s = normalise_uscs(uscs.unwrap_or(""));
    if s.is_empty() {
        return None;
    }
    let primary = s.split('-').next().unwrap_or("");
    if CLAY_SYMBOLS.contains(&primary) || primary.starts_with('C') {
        return Some("clay");
    }
    if primary == "ML" {
        return Some("sandy_silt");
    }
    if primary == "MH" {
        return Some("clayey_silt");
    }
    if (primary.starts_with('S') || primary.starts_with('G')) && primary.chars().count() == 2 {
        return Some("sand");
    }
    None
}

/// `_class_at`: (soil class, uscs) at depth z; unknown soils count as clay (lowest K).
fn class_at(
    layers: &[Layer<'_>],
    z: f64,
    notes: &mut Vec<String>,
) -> CalcResult<(&'static str, String)> {
    let Some(layer) = layer_at(layers, z) else {
        notes.push(format!(
            "No layer defined at {} m; treated as clay (conservative).",
            fmt_g(z)
        ));
        return Ok(("clay", String::new()));
    };
    let uscs = uscs_of(layer.row.get("uscs"))?;
    match decourt_soil_class(Some(&uscs)) {
        Some(class) => Ok((class, uscs)),
        None => {
            let shown = if uscs.is_empty() { "-" } else { uscs.as_str() };
            notes.push(format!(
                "USCS '{shown}' not recognised; treated as clay (conservative)."
            ));
            Ok(("clay", uscs))
        }
    }
}

/// `_nearest`: index (into `tests`) of the test nearest to z among `among`; ties go to the
/// lower N.
fn nearest(tests: &[(f64, f64)], among: &[usize], z: f64) -> usize {
    let key = |i: usize| (py_round((tests[i].0 - z).abs(), 9), tests[i].1);
    let mut best = among[0];
    let mut best_key = key(best);
    for &i in &among[1..] {
        let k = key(i);
        if k.0 < best_key.0 || (k.0 == best_key.0 && k.1 < best_key.1) {
            best = i;
            best_key = k;
        }
    }
    best
}

fn decourt(
    d: f64,
    length: f64,
    tests: &[(f64, f64)],
    layers: &[Layer<'_>],
    pile_type: &str,
    fs_shaft: f64,
    fs_tip: f64,
) -> CalcResult<Map<String, Value>> {
    let mut notes: Vec<String> = Vec::new();
    let deepest = tests[tests.len() - 1].0;
    if length > deepest + 1.0 + TOL {
        return fail("pile tip is below the deepest SPT".into());
    }
    if d > length {
        notes.push("Pile length is shorter than its diameter; check the input.".into());
    }
    let all: Vec<usize> = (0..tests.len()).collect();

    // Tip: tests within one diameter above and below the tip, else the nearest test.
    let mut window: Vec<usize> = all
        .iter()
        .copied()
        .filter(|&i| (tests[i].0 - length).abs() <= d + TOL)
        .collect();
    if window.is_empty() {
        window = vec![nearest(tests, &all, length)];
        notes.push("No SPT within one diameter of the tip; nearest SPT used for Np.".into());
    }
    let mut tip_values = Vec::with_capacity(window.len());
    for &i in &window {
        let n = tests[i].1;
        if n > N_TIP_MAX {
            notes.push("Tip N values above 50 capped at 50.".into());
        }
        tip_values.push(pmin(n, N_TIP_MAX));
    }
    let np = py_sum(&tip_values) / tip_values.len() as f64;
    let (tip_class, tip_uscs) = class_at(layers, length, &mut notes)?;
    let alpha = if pile_type == "driven" {
        1.0
    } else {
        bored_alpha(tip_class)
    };
    let k_tip = decourt_k(tip_class);
    let qp = alpha * k_tip * np;
    let area = std::f64::consts::PI * pw(d, 2.0) / 4.0;
    let q_tip = qp * area;

    // Shaft: 1 m slices from the ground surface; SPTs used for Np are excluded.
    let mut eligible: Vec<usize> = all
        .iter()
        .copied()
        .filter(|i| !window.contains(i) && tests[*i].0 <= length + TOL)
        .collect();
    if eligible.is_empty() {
        eligible = all
            .iter()
            .copied()
            .filter(|&i| tests[i].0 <= length + TOL)
            .collect();
        if eligible.is_empty() {
            eligible = all.clone();
        }
        notes.push(
            "No SPT along the shaft outside the tip zone; tip-zone SPTs used for the shaft.".into(),
        );
    }
    let perimeter = std::f64::consts::PI * d;
    let mut slices: Vec<Value> = Vec::new();
    let mut q_shaft = 0.0;
    let mut n_weighted = 0.0;
    let n_slices = ((length - 1e-9).ceil() as i64).max(1);
    for i in 0..n_slices {
        let top = i as f64;
        let base = pmin((i + 1) as f64, length);
        let thickness = base - top;
        if thickness <= TOL {
            continue;
        }
        let last = i == n_slices - 1;
        let mut inside: Vec<usize> = eligible
            .iter()
            .copied()
            .filter(|&j| {
                let z = tests[j].0;
                (top - TOL <= z && z < base - TOL) || (last && (z - base).abs() <= TOL)
            })
            .collect();
        if inside.is_empty() {
            inside = vec![nearest(tests, &eligible, (top + base) / 2.0)];
        }
        let capped: Vec<f64> = inside
            .iter()
            .map(|&j| pmin(N_SHAFT_MAX, pmax(N_SHAFT_MIN, tests[j].1)))
            .collect();
        let n_bar = py_sum(&capped) / inside.len() as f64;
        let (class, uscs) = class_at(layers, (top + base) / 2.0, &mut notes)?;
        let beta = if pile_type == "driven" {
            1.0
        } else {
            bored_beta(class)
        };
        let qs = beta * 10.0 * (n_bar / 3.0 + 1.0);
        let q_slice = qs * perimeter * thickness;
        q_shaft += q_slice;
        n_weighted += n_bar * thickness;
        slices.push(json!({
            "top": rv(top, 2),
            "base": rv(base, 2),
            "uscs": uscs,
            "soil_class": class,
            "n_bar": rv(n_bar, 2),
            "beta": rv(beta, 3),
            "qs": rv(qs, 1),
            "Qs": rv(q_slice, 1),
        }));
    }

    let q_ult = q_tip + q_shaft;
    let q_allow = q_tip / fs_tip + q_shaft / fs_shaft;
    notes.push("Shaft N values limited to 3 <= N <= 50; SPTs used for the tip are excluded from the shaft.".into());
    notes.push("Shaft computed in 1 m slices from the ground surface; slice N is the mean of SPTs in the slice, else the nearest SPT.".into());
    notes.push(
        "Negative skin friction, group effects, uplift and settlement are not considered.".into(),
    );
    notes.push("Structural capacity of the pile section must be checked separately.".into());
    notes.push(PRELIMINARY_NOTE.into());
    let out = json!({
        "method": "Decourt (1982, 1996) SPT method",
        "tip": {
            "depth": rv(length, 2),
            "uscs": tip_uscs,
            "soil_class": tip_class,
            "N_values": tip_values.iter().map(|n| rv(*n, 1)).collect::<Vec<_>>(),
            "Np": rv(np, 2),
            "K": rv(k_tip, 1),
            "alpha": rv(alpha, 3),
            "qp": rv(qp, 1),
            "area": rv(area, 5),
            "Qp": rv(q_tip, 1),
        },
        "shaft": {
            "perimeter": rv(perimeter, 4),
            "n_bar_mean": rv(n_weighted / length, 2),
            "slices": slices,
            "Qs": rv(q_shaft, 1),
        },
        "Qp": rv(q_tip, 1),
        "Qs": rv(q_shaft, 1),
        "Qult": rv(q_ult, 1),
        "Qallow": rv(q_allow, 1),
        "units": {"stress": "kPa", "force": "kN", "length": "m"},
        "notes": unique(&notes),
    });
    match out {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

/// Inputs of [`pile_capacity_decourt`] and [`pile_capacity_profile`] (Python defaults:
/// `pile_type = "driven"`, `fs_shaft = fs_tip = 2.5`).
#[derive(Debug, Clone, Copy)]
pub struct PileArgs<'a> {
    pub diameter: f64,
    /// `[{"depth": m, "n": blows}, ...]`
    pub spt: &'a Value,
    /// `[{"top": m, "base": m, "uscs": str}, ...]`
    pub layers: &'a Value,
    pub pile_type: &'a str,
    pub fs_shaft: f64,
    pub fs_tip: f64,
}

struct PileInputs<'a> {
    d: f64,
    tests: Vec<(f64, f64)>,
    layers: Vec<Layer<'a>>,
    pile_type: String,
    fs_shaft: f64,
    fs_tip: f64,
}

fn pile_inputs<'a>(a: &PileArgs<'a>) -> CalcResult<PileInputs<'a>> {
    let d = num_f("diameter", a.diameter, above(0.0))?;
    if d > 5.0 {
        return fail("diameter must be at most 5 m".into());
    }
    let tests = parse_spt(a.spt)?;
    let layers = parse_layer_bounds(a.layers)?;
    let pile_type = py_strip(a.pile_type).to_lowercase();
    if pile_type != "driven" && pile_type != "bored" {
        return fail("pile_type must be 'driven' or 'bored'".into());
    }
    let fs_shaft = num_f("fs_shaft", a.fs_shaft, at_least(1.0))?;
    let fs_tip = num_f("fs_tip", a.fs_tip, at_least(1.0))?;
    Ok(PileInputs {
        d,
        tests,
        layers,
        pile_type,
        fs_shaft,
        fs_tip,
    })
}

/// `pile_capacity_decourt`: axial compression capacity of a single pile of the given length from
/// SPT N values (Decourt). Qp = alpha K Np Ap; Qs = sum(beta 10 (N/3 + 1) perimeter dz);
/// Qallow = Qp/fs_tip + Qs/fs_shaft.
pub fn pile_capacity_decourt(a: &PileArgs<'_>, length: f64) -> CalcResult<Value> {
    let p = pile_inputs(a)?;
    let length = num_f("length", length, above(0.0))?;
    let mut out = decourt(
        p.d,
        length,
        &p.tests,
        &p.layers,
        &p.pile_type,
        p.fs_shaft,
        p.fs_tip,
    )?;
    out.insert(
        "inputs".into(),
        json!({
            "diameter": float(p.d), "length": float(length), "pile_type": p.pile_type,
            "fs_shaft": float(p.fs_shaft), "fs_tip": float(p.fs_tip), "n_spt": int(p.tests.len() as i64),
        }),
    );
    Ok(Value::Object(out))
}

/// `pile_capacity_profile`: Decourt capacity for pile lengths from 2 m to the deepest SPT in 1 m
/// steps (for charts).
pub fn pile_capacity_profile(a: &PileArgs<'_>) -> CalcResult<Value> {
    let p = pile_inputs(a)?;
    let deepest = p.tests[p.tests.len() - 1].0;
    if deepest < 2.0 {
        return fail("the deepest SPT must be at least 2 m deep for a profile".into());
    }
    let mut rows: Vec<Value> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let last = (deepest + 1e-9).floor() as i64;
    for length in 2..=last {
        let res = decourt(
            p.d,
            length as f64,
            &p.tests,
            &p.layers,
            &p.pile_type,
            p.fs_shaft,
            p.fs_tip,
        )?;
        if let Some(Value::Array(ns)) = res.get("notes") {
            notes.extend(ns.iter().filter_map(|n| n.as_str().map(String::from)));
        }
        let field = |k: &str| res.get(k).cloned().unwrap_or(Value::Null);
        rows.push(json!({
            "length": float(length as f64),
            "Qp": field("Qp"),
            "Qs": field("Qs"),
            "Qult": field("Qult"),
            "Qallow": field("Qallow"),
        }));
    }
    let mut notes: Vec<String> = unique(&notes)
        .into_iter()
        .filter(|n| n != PRELIMINARY_NOTE)
        .collect();
    notes.push(PRELIMINARY_NOTE.into());
    Ok(json!({
        "method": "Decourt (1982, 1996) SPT method",
        "profile": rows,
        "units": {"force": "kN", "length": "m"},
        "inputs": {"diameter": float(p.d), "pile_type": p.pile_type, "fs_shaft": float(p.fs_shaft),
                   "fs_tip": float(p.fs_tip), "n_spt": int(p.tests.len() as i64)},
        "notes": notes,
    }))
}

// --------------------------------------------------------------------------- C) consolidation

/// Inputs of [`consolidation_settlement`] (Python defaults: `L = None`, `Df = 0`, `gw_depth = None`).
#[derive(Debug, Clone, Copy)]
pub struct SettlementArgs<'a> {
    /// `[{"top", "base", "gamma", "gamma_sat"?, "Cc", "Cr"?, "e0", "sigma_p"?, "uscs"?}, ...]`
    pub layers: &'a Value,
    pub q: f64,
    pub b: f64,
    pub l: Option<f64>,
    pub df: f64,
    pub gw_depth: Option<f64>,
}

struct Props {
    index: usize,
    top: f64,
    base: f64,
    cc: f64,
    cr: f64,
    e0: f64,
    sigma_p: Option<f64>,
    uscs: String,
}

/// `consolidation_settlement`: one-dimensional primary consolidation settlement under a footing
/// (2:1 stress spread). Layers must be continuous from the ground surface; `q` is the net
/// pressure at the footing base (depth Df).
pub fn consolidation_settlement(a: &SettlementArgs<'_>) -> CalcResult<Value> {
    let lay = parse_layer_bounds(a.layers)?;
    check_continuous(&lay)?;
    let q = num_f("q", a.q, at_least(0.0))?;
    let b = num_f("B", a.b, above(0.0))?;
    let l = match a.l {
        Some(l) => {
            let l = num_f("L", l, above(0.0))?;
            if l < b - TOL {
                return fail("L must be at least B (B is the shorter side)".into());
            }
            Some(l)
        }
        None => None,
    };
    let df = num_f("Df", a.df, at_least(0.0))?;
    let gw_depth = match a.gw_depth {
        Some(g) => Some(num_f("gw_depth", g, at_least(0.0))?),
        None => None,
    };

    let mut notes: Vec<String> = Vec::new();
    let mut props: Vec<Props> = Vec::new();
    let mut stress_layers: Vec<(f64, f64, f64, f64)> = Vec::new();
    for layer in &lay {
        let i = layer.index;
        let row = layer.row;
        let below_water = gw_depth.is_some_and(|gw| layer.base > gw);
        let gamma = num_v(&format!("layers[{i}].gamma"), row.get("gamma"), above(0.0))?;
        let gamma_sat = match get(row, "gamma_sat") {
            None => {
                if below_water {
                    notes.push("gamma_sat not given for a layer below the water table; gamma used (conservative).".into());
                }
                gamma
            }
            Some(v) => num_v(&format!("layers[{i}].gamma_sat"), Some(v), above(0.0))?,
        };
        if below_water && gamma_sat <= GAMMA_W {
            return fail(format!(
                "layers[{i}]: unit weight below the water table must exceed 9.81 kN/m3"
            ));
        }
        let cc = num_v(
            &format!("layers[{i}].Cc"),
            row.get("Cc"),
            between(0.0, 10.0),
        )?;
        let cr = match get(row, "Cr") {
            None => cc / 5.0,
            Some(v) => num_v(&format!("layers[{i}].Cr"), Some(v), between(0.0, 10.0))?,
        };
        if cr > cc {
            notes.push(format!("Layer {i}: Cr is larger than Cc; check the input."));
        }
        let e0 = num_v(
            &format!("layers[{i}].e0"),
            row.get("e0"),
            Lim {
                min: Some(0.0),
                max: Some(20.0),
                excl: true,
            },
        )?;
        let sigma_p = match get(row, "sigma_p") {
            None => None,
            Some(v) => Some(num_v(&format!("layers[{i}].sigma_p"), Some(v), above(0.0))?),
        };
        props.push(Props {
            index: i,
            top: layer.top,
            base: layer.base,
            cc,
            cr,
            e0,
            sigma_p,
            uscs: uscs_of(row.get("uscs"))?,
        });
        stress_layers.push((layer.top, layer.base, gamma, gamma_sat));
    }

    if df >= lay[lay.len() - 1].base - TOL {
        return fail("footing base Df is at or below the deepest layer".into());
    }

    let mut rows: Vec<Value> = Vec::new();
    let mut total = 0.0;
    for p in &props {
        let top = pmax(p.top, df);
        let base = p.base;
        if base - top <= TOL {
            continue;
        }
        let n_sub = (((base - top) - 1e-9).ceil() as i64).max(1);
        let h = (base - top) / n_sub as f64;
        for j in 0..n_sub {
            let s_top = top + j as f64 * h;
            let s_base = s_top + h;
            let mid = (s_top + s_base) / 2.0;
            let (_, _, s0) = vertical_stress(&stress_layers, mid, gw_depth)?;
            if s0 <= 0.0 {
                return fail(format!(
                    "effective stress is not positive at {} m; check unit weights",
                    fmt_g(mid)
                ));
            }
            let z = mid - df;
            let ds = match l {
                None => q * b / (b + z),
                Some(l) => q * b * l / ((b + z) * (l + z)),
            };
            let (cc, cr, e0) = (p.cc, p.cr, p.e0);
            let mut sp = p.sigma_p;
            let s1 = s0 + ds;
            let mut state = "NC";
            if let Some(v) = sp {
                if v < s0 - 1e-6 {
                    notes.push(format!("Layer {}: sigma_p is below the in-situ effective stress; treated as normally consolidated.", p.index));
                    sp = None;
                }
            }
            let settle = match sp {
                Some(v) if v > s0 + 1e-9 => {
                    if s1 <= v {
                        state = "OC";
                        cr * h / (1.0 + e0) * (s1 / s0).log10()
                    } else {
                        state = "OC->NC";
                        cr * h / (1.0 + e0) * (v / s0).log10()
                            + cc * h / (1.0 + e0) * (s1 / v).log10()
                    }
                }
                _ => cc * h / (1.0 + e0) * (s1 / s0).log10(),
            };
            total += settle;
            rows.push(json!({
                "layer": int(p.index as i64),
                "uscs": p.uscs,
                "top": rv(s_top, 3),
                "base": rv(s_base, 3),
                "thickness": rv(h, 3),
                "mid_depth": rv(mid, 3),
                "sigma_v0_eff": rv(s0, 1),
                "delta_sigma": rv(ds, 1),
                "sigma_p": rv_opt(sp, 1),
                "state": state,
                "settlement_mm": rv(settle * 1000.0, 1),
            }));
        }
    }

    notes.push(
        "Primary consolidation only; immediate and secondary compression are not included.".into(),
    );
    notes.push("Stress increase by the approximate 2:1 method; footing assumed flexible.".into());
    notes.push(
        "Layers are split into sublayers of at most 1 m; stresses taken at sublayer mid-depth."
            .into(),
    );
    notes.push(PRELIMINARY_NOTE.into());
    Ok(json!({
        "method": "1D consolidation (Terzaghi; Cc/Cr e-log p) with 2:1 stress distribution",
        "sublayers": rows,
        "total_settlement_mm": rv(total * 1000.0, 1),
        "units": {"stress": "kPa", "settlement": "mm", "length": "m"},
        "inputs": {"q": float(q), "B": float(b), "L": opt(l), "footing": if l.is_none() { "strip" } else { "rectangular" },
                   "Df": float(df), "gw_depth": opt(gw_depth), "n_layers": int(lay.len() as i64)},
        "notes": unique(&notes),
    }))
}

// --------------------------------------------------------------------------- D) liquefaction

fn liq_fines_default(primary: &str) -> Option<f64> {
    match primary {
        "SP" | "SW" | "GP" | "GW" => Some(5.0),
        "SM" | "GM" => Some(25.0),
        "SC" | "GC" => Some(30.0),
        "ML" => Some(60.0),
        _ => None,
    }
}

const CLAY_LIKE: [&str; 6] = ["CL", "CH", "OL", "OH", "PT", "MH"];

/// `crr_7p5_idriss_boulanger`: CRR for M = 7.5 and sigma'v = 1 atm (Idriss & Boulanger 2014);
/// 2.0 at (N1)60cs >= 37.5.
pub fn crr_7p5_idriss_boulanger(n1_60cs: f64) -> CalcResult<f64> {
    let n = num_f("n1_60cs", n1_60cs, at_least(0.0))?;
    if n >= 37.5 {
        return Ok(2.0);
    }
    Ok((n / 14.1 + pw(n / 126.0, 2.0) - pw(n / 23.6, 3.0) + pw(n / 25.4, 4.0) - 2.8).exp())
}

/// `msf_idriss_boulanger`: magnitude scaling factor (Idriss & Boulanger 2014).
pub fn msf_idriss_boulanger(n1_60cs: f64, magnitude: f64) -> CalcResult<f64> {
    let n = num_f("n1_60cs", n1_60cs, at_least(0.0))?;
    let m = num_f("magnitude", magnitude, between(4.0, 9.5))?;
    let msf_max = pmin(2.2, 1.09 + pw(n / 31.5, 2.0));
    Ok(1.0 + (msf_max - 1.0) * (8.64 * (-m / 4.0).exp() - 1.325))
}

/// `rd_idriss_boulanger`: shear stress reduction factor rd (Idriss 1999).
pub fn rd_idriss_boulanger(depth: f64, magnitude: f64) -> CalcResult<f64> {
    let z = num_f("depth", depth, between(0.0, 34.0))?;
    let m = num_f("magnitude", magnitude, between(4.0, 9.5))?;
    let a = -1.012 - 1.126 * (z / 11.73 + 5.133).sin();
    let b = 0.106 + 0.118 * (z / 11.28 + 5.142).sin();
    Ok((a + b * m).exp())
}

/// `_cb`: borehole diameter correction.
fn cb_of(diameter_mm: f64) -> f64 {
    if diameter_mm <= 115.0 {
        1.0
    } else if diameter_mm <= 150.0 {
        1.0 + (diameter_mm - 115.0) / 35.0 * 0.05
    } else if diameter_mm <= 200.0 {
        1.05 + (diameter_mm - 150.0) / 50.0 * 0.10
    } else {
        1.15
    }
}

/// `_cr`: rod length correction.
fn cr_of(rod_length: f64) -> f64 {
    if rod_length < 3.0 {
        0.75
    } else if rod_length < 4.0 {
        0.80
    } else if rod_length < 6.0 {
        0.85
    } else if rod_length < 10.0 {
        0.95
    } else {
        1.0
    }
}

/// Inputs of [`liquefaction_spt`] (Python defaults: magnitude 7.5, energy_ratio 60,
/// borehole_diameter_mm 100, rod_extra_m 1.5, sampler_liners false).
#[derive(Debug, Clone, Copy)]
pub struct LiquefactionArgs<'a> {
    pub spt: &'a Value,
    /// `[{"top", "base", "uscs"?, "gamma"?, "gamma_sat"?, "fines"?, "pi"?}, ...]`
    pub layers: &'a Value,
    pub gw_depth: f64,
    pub amax_g: f64,
    pub magnitude: f64,
    pub energy_ratio: f64,
    pub borehole_diameter_mm: f64,
    pub rod_extra_m: f64,
    pub sampler_liners: bool,
}

impl<'a> LiquefactionArgs<'a> {
    /// The Python defaults for everything but the required inputs.
    pub fn new(spt: &'a Value, layers: &'a Value, gw_depth: f64, amax_g: f64) -> Self {
        LiquefactionArgs {
            spt,
            layers,
            gw_depth,
            amax_g,
            magnitude: 7.5,
            energy_ratio: 60.0,
            borehole_diameter_mm: 100.0,
            rod_extra_m: 1.5,
            sampler_liners: false,
        }
    }
}

/// `liquefaction_spt`: liquefaction triggering factor of safety per SPT (Idriss & Boulanger
/// 2014). Layers must be continuous from the ground surface (unit weights default to 18/19
/// kN/m3); `gw_depth` is the water table depth during the earthquake.
pub fn liquefaction_spt(a: &LiquefactionArgs<'_>) -> CalcResult<Value> {
    let tests = parse_spt(a.spt)?;
    let lay = parse_layer_bounds(a.layers)?;
    check_continuous(&lay)?;
    let gw = num_f("gw_depth", a.gw_depth, at_least(0.0))?;
    let amax = num_f(
        "amax_g",
        a.amax_g,
        Lim {
            min: Some(0.0),
            max: Some(2.0),
            excl: true,
        },
    )?;
    let mag = num_f("magnitude", a.magnitude, between(4.0, 9.5))?;
    let er = num_f("energy_ratio", a.energy_ratio, between(20.0, 100.0))?;
    let dia = num_f("borehole_diameter_mm", a.borehole_diameter_mm, above(0.0))?;
    let rod_extra = num_f("rod_extra_m", a.rod_extra_m, between(0.0, 10.0))?;

    let mut notes: Vec<String> = Vec::new();
    let mut stress_layers: Vec<(f64, f64, f64, f64)> = Vec::new();
    for layer in &lay {
        let i = layer.index;
        let row = layer.row;
        let g = match get(row, "gamma") {
            None => num_f(&format!("layers[{i}].gamma"), 18.0, above(0.0))?,
            Some(v) => num_v(&format!("layers[{i}].gamma"), Some(v), above(0.0))?,
        };
        let gs = match get(row, "gamma_sat") {
            None => num_f(&format!("layers[{i}].gamma_sat"), 19.0, above(0.0))?,
            Some(v) => num_v(&format!("layers[{i}].gamma_sat"), Some(v), above(0.0))?,
        };
        if layer.base > gw && gs <= GAMMA_W {
            return fail(format!("layers[{i}]: gamma_sat must exceed 9.81 kN/m3"));
        }
        if let Some(v) = get(row, "fines") {
            num_v(&format!("layers[{i}].fines"), Some(v), between(0.0, 100.0))?;
        }
        if let Some(v) = get(row, "pi") {
            num_v(&format!("layers[{i}].pi"), Some(v), between(0.0, 200.0))?;
        }
        stress_layers.push((layer.top, layer.base, g, gs));
    }
    if tests[tests.len() - 1].0 > lay[lay.len() - 1].base + 1e-6 {
        return fail("an SPT is below the deepest layer".into());
    }

    let ce = er / 60.0;
    let cb = cb_of(dia);
    let cs = 1.0;
    if !(65.0..=200.0).contains(&dia) {
        notes.push(
            "Borehole diameter outside 65-200 mm; CB taken at the nearest end of the range.".into(),
        );
    }
    if a.sampler_liners {
        notes.push("Sampler correction CS = 1.0 (standard sampler with liners).".into());
    } else {
        notes.push("Sampler correction CS = 1.0 assumed; a sampler without liners may justify CS = 1.1-1.3 (1.0 is conservative).".into());
    }

    let mut rows: Vec<Map<String, Value>> = Vec::new();
    for &(depth, n) in &tests {
        let Some(layer) = layer_at(&lay, depth) else {
            return fail(format!("no layer defined at {} m", fmt_g(depth)));
        };
        let uscs = uscs_of(layer.row.get("uscs"))?;
        let primary = uscs.split('-').next().unwrap_or("").to_string();
        let pi = get(layer.row, "pi").and_then(Value::as_f64);
        let (sv, u, sve) = vertical_stress(&stress_layers, depth, Some(gw))?;
        let mut row = Map::new();
        for (k, v) in [
            ("depth", rv(depth, 2)),
            ("n", rv(n, 1)),
            ("uscs", Value::String(uscs.clone())),
            ("sigma_v", rv(sv, 1)),
            ("u", rv(u, 1)),
            ("sigma_v_eff", rv(sve, 1)),
        ] {
            row.insert(k.into(), v);
        }
        for k in [
            "CE",
            "CB",
            "CR",
            "CS",
            "N60",
            "fines",
            "delta_n1_60",
            "CN",
            "N1_60",
            "N1_60cs",
            "rd",
            "CSR",
            "CRR_7p5_1atm",
            "MSF",
            "K_sigma",
            "CRR",
            "FS",
        ] {
            row.insert(k.into(), Value::Null);
        }
        row.insert("status".into(), Value::String(String::new()));
        row.insert("remark".into(), Value::String(String::new()));
        let set = |row: &mut Map<String, Value>, k: &str, v: Value| {
            row.insert(k.into(), v);
        };

        if depth > 20.0 + TOL {
            set(&mut row, "status", "below 20 m (not evaluated)".into());
            rows.push(row);
            continue;
        }
        if depth < gw - TOL {
            set(&mut row, "status", "above water table".into());
            rows.push(row);
            continue;
        }
        let low_pi_silty_clay = uscs == "CL-ML" || uscs == "ML-CL";
        if (CLAY_LIKE.contains(&primary.as_str()) && !low_pi_silty_clay)
            || pi.is_some_and(|p| p > 7.0)
        {
            set(
                &mut row,
                "status",
                "not susceptible (clay-like behaviour)".into(),
            );
            rows.push(row);
            continue;
        }
        if sve <= 0.0 {
            return fail(format!(
                "effective stress is not positive at {} m",
                fmt_g(depth)
            ));
        }

        let fc = if let Some(f) = get(layer.row, "fines").and_then(Value::as_f64) {
            f
        } else if low_pi_silty_clay {
            notes.push(
                "CL-ML evaluated as sand-like (low plasticity); fines content 60% assumed.".into(),
            );
            60.0
        } else if let Some(f) = liq_fines_default(&primary) {
            notes.push(
                "Fines content not given for some layers; default by USCS group used.".into(),
            );
            f
        } else {
            let shown = if uscs.is_empty() { "-" } else { uscs.as_str() };
            notes.push(format!(
                "USCS '{shown}' not recognised; evaluated as clean sand (FC = 5%, conservative)."
            ));
            5.0
        };

        let cr = cr_of(depth + rod_extra);
        let n60 = n * ce * cb * cr * cs;
        let dn = (1.63 + 9.7 / (fc + 0.01) - pw(15.7 / (fc + 0.01), 2.0)).exp();
        let mut n1cs = n60 + dn;
        let mut cn = 1.0;
        for _ in 0..100 {
            let m_exp = 0.784 - 0.0768 * pmin(pmax(n1cs, 0.0), 46.0).sqrt();
            cn = pmin(1.7, pw(PA / sve, m_exp));
            let new = cn * n60 + dn;
            if (new - n1cs).abs() < 1e-6 {
                n1cs = new;
                break;
            }
            n1cs = new;
        }
        let n1 = cn * n60;
        let rd = rd_idriss_boulanger(depth, mag)?;
        let csr = 0.65 * (sv / sve) * amax * rd;
        for (k, v) in [
            ("CE", rv(ce, 3)),
            ("CB", rv(cb, 3)),
            ("CR", rv(cr, 3)),
            ("CS", rv(cs, 3)),
            ("N60", rv(n60, 1)),
            ("fines", rv(fc, 1)),
            ("delta_n1_60", rv(dn, 2)),
            ("CN", rv(cn, 3)),
            ("N1_60", rv(n1, 1)),
            ("N1_60cs", rv(n1cs, 1)),
            ("rd", rv(rd, 3)),
            ("CSR", rv(csr, 3)),
        ] {
            set(&mut row, k, v);
        }
        if n1cs >= 37.5 {
            let crr = 2.0;
            let fs = crr / csr;
            set(&mut row, "CRR_7p5_1atm", float(2.0));
            set(&mut row, "CRR", float(2.0));
            set(&mut row, "FS", rv(fs, 3));
            set(&mut row, "status", "not liquefiable".into());
            set(
                &mut row,
                "remark",
                "(N1)60cs >= 37.5: too dense to liquefy (CRR capped at 2.0).".into(),
            );
            rows.push(row);
            continue;
        }
        let crr75 = crr_7p5_idriss_boulanger(n1cs)?;
        let msf = msf_idriss_boulanger(n1cs, mag)?;
        let c_sigma = pmin(0.3, 1.0 / (18.9 - 2.55 * n1cs.sqrt()));
        let k_sigma = pmin(1.1, 1.0 - c_sigma * (sve / PA).ln());
        let crr = crr75 * msf * k_sigma;
        let fs = crr / csr;
        let status = if fs < 1.0 {
            "liquefiable"
        } else if fs < 1.3 {
            "marginal"
        } else {
            "not liquefiable"
        };
        for (k, v) in [
            ("CRR_7p5_1atm", rv(crr75, 3)),
            ("MSF", rv(msf, 3)),
            ("K_sigma", rv(k_sigma, 3)),
            ("CRR", rv(crr, 3)),
            ("FS", rv(fs, 3)),
            ("status", status.into()),
        ] {
            set(&mut row, k, v);
        }
        rows.push(row);
    }

    let has = |r: &Map<String, Value>, s: &str| r.get("status").and_then(Value::as_str) == Some(s);
    let fs_values: Vec<f64> = rows
        .iter()
        .filter_map(|r| r.get("FS").and_then(Value::as_f64))
        .collect();
    let n_evaluated = rows
        .iter()
        .filter(|r| !r.get("FS").is_none_or(Value::is_null))
        .count();
    let liq: Vec<&Map<String, Value>> = rows.iter().filter(|r| has(r, "liquefiable")).collect();
    let n_marginal = rows.iter().filter(|r| has(r, "marginal")).count();
    if !liq.is_empty() {
        notes.push("Liquefiable layers found: assess settlement, lateral spreading and loss of pile/footing support.".into());
    }
    notes.push("Rod length taken as SPT depth + rod_extra_m for CR.".into());
    notes.push("SPTs deeper than 20 m are not evaluated.".into());
    notes.push(PRELIMINARY_NOTE.into());
    let min_fs = fs_values
        .split_first()
        .map(|(first, rest)| rest.iter().fold(*first, |m, v| pmin(m, *v)));
    Ok(json!({
        "method": "Idriss & Boulanger (2014) SPT-based liquefaction triggering procedure",
        "rows": rows,
        "summary": {
            "n_tests": int(rows.len() as i64),
            "n_evaluated": int(n_evaluated as i64),
            "n_liquefiable": int(liq.len() as i64),
            "n_marginal": int(n_marginal as i64),
            "shallowest_liquefiable_depth": liq.first().and_then(|r| r.get("depth")).cloned().unwrap_or(Value::Null),
            "min_fs": rv_opt(min_fs, 3),
        },
        "units": {"stress": "kPa", "length": "m"},
        "inputs": {"gw_depth": float(gw), "amax_g": float(amax), "magnitude": float(mag), "energy_ratio": float(er),
                   "borehole_diameter_mm": float(dia), "rod_extra_m": float(rod_extra), "sampler_liners": a.sampler_liners},
        "notes": unique(&notes),
    }))
}

/// Settlement layer rows as the analysis form sends them (every cell a string, empty cells "")
/// turned into what [`consolidation_settlement`] reads: numeric text becomes a number and empty
/// cells are dropped (so Cr, sigma_p and gamma_sat fall back to their defaults).
///
/// The Python server passes the form rows through unchanged, so any settlement run from the
/// form fails with "layers[0].top must be a number"; the analysis runner should call this first.
pub fn settlement_layers_from_form(layers: &Value) -> Value {
    let Value::Array(rows) = layers else {
        return layers.clone();
    };
    Value::Array(
        rows.iter()
            .map(|row| match row {
                Value::Object(cells) => {
                    let mut out = Map::new();
                    for (k, v) in cells {
                        match v {
                            Value::String(s) if py_strip(s).is_empty() => {}
                            Value::String(s) if k != "uscs" => {
                                match crate::calcbase::num(Some(v)) {
                                    Some(x) => {
                                        out.insert(k.clone(), float(x));
                                    }
                                    None => {
                                        out.insert(k.clone(), Value::String(s.clone()));
                                    }
                                }
                            }
                            other => {
                                out.insert(k.clone(), other.clone());
                            }
                        }
                    }
                    Value::Object(out)
                }
                other => other.clone(),
            })
            .collect(),
    )
}

#[cfg(test)]
#[path = "engineering_tests.rs"]
mod tests;
