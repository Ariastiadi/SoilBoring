//! Slope stability (port of `backend/app/eng_slope.py`): infinite slope with seepage, and circular
//! slip surfaces by the simplified Bishop method (ordinary method of slices for comparison) with
//! a grid search.
//!
//! SI units: m, kPa, kN/m3; forces per metre run.
//!
//! Geometry of the circular analysis: x to the right, y up; the ground rises from the toe on the
//! left to the crest on the right, so the slip mass moves to the left. Soil layers are horizontal
//! and given by their bottom elevation (the last layer goes down without limit). Pore pressure
//! comes from a phreatic line (u = gamma_w * vertical depth below it) or from ru = u / sigma_v.
//! A pseudo-static horizontal force kh*W acts at each slice centroid, out of the slope.
//!
//! The grid search tries the same circles in the same order as the Python version, so it finds
//! the same critical circle. It keeps the Python wall-clock budget for the refinement passes
//! ([`SEARCH_BUDGET_S`]); the whole search takes a few milliseconds here, so all three passes
//! always run and the result does not depend on the machine.

use std::time::Instant;

use serde_json::{json, Map, Value};

use super::engineering::{GAMMA_W, PRELIMINARY_NOTE};
use super::util::{
    cell, choice, degrees, need, pmax, pmin, pw, py_hypot, py_split, py_strip, r3, radians, val,
};
use super::wall::standards;
use crate::calcbase::{
    axis, chart, float, int, item, num, opt, rnd, s, series, table, Calc, CalcError, CalcResult,
    Data,
};

type Point = (f64, f64);

pub const STANDARDS: [(&str, &str); 6] = [
    (
        "SNI 8460:2017",
        "Geotechnical design requirements: minimum factors of safety for slopes",
    ),
    (
        "Bishop (1955)",
        "The use of the slip circle in the stability analysis of slopes, Géotechnique 5",
    ),
    ("Fellenius (1936)", "Ordinary method of slices"),
    (
        "Duncan, Wright & Brandon (2014)",
        "Soil Strength and Slope Stability, 2nd ed.",
    ),
    (
        "Das (2010)",
        "Principles of Geotechnical Engineering: infinite slope with seepage",
    ),
    (
        "Giam & Donald (1989)",
        "ACADS slope stability programs review: benchmark problems",
    ),
];

pub const MAX_LAYERS: usize = 5;
/// Wall-clock limit for the refinement passes of the grid search (serverless request).
pub const SEARCH_BUDGET_S: f64 = 1.4;

fn err<T>(message: impl Into<String>) -> CalcResult<T> {
    Err(CalcError::new(message))
}

/// Python's message for a float divided by zero.
fn div(a: f64, b: f64) -> CalcResult<f64> {
    if b == 0.0 {
        return err("float division by zero");
    }
    Ok(a / b)
}

/// Class of a factor of safety after the SNI 8460:2017 slope table (1.25 / 1.5 / 2.0) and
/// FS >= 1.1 pseudo-static.
pub fn classify(fs: f64, seismic: bool) -> &'static str {
    if seismic {
        return if fs >= 1.1 {
            "Stable under the seismic load (FS ≥ 1.1)"
        } else {
            "Unsafe under the seismic load (FS < 1.1)"
        };
    }
    if fs >= 1.5 {
        return "Stable (FS ≥ 1.5)";
    }
    if fs >= 1.25 {
        return "Marginal (1.25 ≤ FS < 1.5): only where the analysis uncertainty is low and repair costs are comparable";
    }
    if fs >= 1.0 {
        return "Unsafe (FS < 1.25)";
    }
    "Failure expected (FS < 1)"
}

// --------------------------------------------------------------------------- (a) infinite slope

/// Result of [`infinite_slope`].
#[derive(Debug, Clone, Copy)]
pub struct InfiniteSlope {
    pub fs: f64,
    pub sigma_n_eff: f64,
    pub tau: f64,
    pub u: f64,
}

/// FS of an infinite slope with seepage parallel to the surface (Das). The water table is m*z
/// above the slip plane (m = 0 dry, m = 1 water at the surface). Per unit length of slope:
/// N' = W cos(b) - kh W sin(b) - u, T = W sin(b) + kh W cos(b), u = gamma_w m z cos^2(b).
#[allow(clippy::too_many_arguments)]
pub fn infinite_slope(
    c: f64,
    phi_deg: f64,
    gamma: f64,
    gamma_sat: f64,
    beta_deg: f64,
    z: f64,
    m: f64,
    kh: f64,
) -> InfiniteSlope {
    let b = radians(beta_deg);
    let w = (gamma * (1.0 - m) + gamma_sat * m) * z * b.cos();
    let u = GAMMA_W * m * z * pw(b.cos(), 2.0);
    let n_eff = w * b.cos() - kh * w * b.sin() - u;
    let t = w * b.sin() + kh * w * b.cos();
    let fs = (c + pmax(0.0, n_eff) * radians(phi_deg).tan()) / t;
    InfiniteSlope {
        fs,
        sigma_n_eff: n_eff,
        tau: t,
        u,
    }
}

fn infinite(inputs: &Data) -> CalcResult<Value> {
    let n = |key: &str, label: &str, default: Option<f64>, lo: f64, hi: f64| {
        need(inputs, key, label, default, Some(lo), Some(hi))
    };
    let beta = n("beta", "Slope angle β", None, 1.0, 80.0)?;
    let z = n("z", "Depth of the slip plane z", None, 0.1, 100.0)?;
    let m = n("m", "Water height ratio m", Some(0.0), 0.0, 1.0)?;
    let gamma = n("gamma", "Unit weight γ", None, 10.0, 25.0)?;
    let gamma_sat = n(
        "gamma_sat",
        "Saturated unit weight γsat",
        Some(gamma + 1.0),
        GAMMA_W + 0.1,
        26.0,
    )?;
    let c = n("c", "Cohesion c'", Some(0.0), 0.0, 500.0)?;
    let phi = n("phi", "Friction angle φ'", None, 0.0, 50.0)?;
    let kh = n("kh", "Seismic coefficient kh", Some(0.0), 0.0, 0.6)?;
    let req = n(
        "fs_req",
        "Required FS",
        Some(if kh > 0.0 { 1.1 } else { 1.5 }),
        1.0,
        3.0,
    )?;
    if c == 0.0 && phi == 0.0 {
        return err("Enter c' or φ'");
    }
    let res = infinite_slope(c, phi, gamma, gamma_sat, beta, z, m, kh);
    let fs = res.fs;
    let depths: Vec<f64> = (1..41).map(|i| z * i as f64 / 20.0).collect();
    let curve: Vec<(Option<f64>, Option<f64>)> = depths
        .iter()
        .map(|&d| {
            let f = infinite_slope(c, phi, gamma, gamma_sat, beta, d, m, kh).fs;
            (Some(pmin(f, 5.0)), Some(d))
        })
        .collect();
    let charts = vec![chart(
        "Factor of safety with depth of the slip plane",
        axis("FS (capped at 5)", false, false),
        axis("Depth z (m)", false, true),
        vec![
            series("FS", &curve, "line", false),
            series(
                "Required FS",
                &[
                    (Some(req), Some(depths[0])),
                    (Some(req), Some(depths[depths.len() - 1])),
                ],
                "line",
                true,
            ),
        ],
    )];
    let mut notes: Vec<String> = vec![
        "Infinite slope: slip plane parallel to the surface, seepage parallel to the slope, end effects ignored.".into(),
        "m = 0: dry; m = 1: water table at the ground surface.".into(),
    ];
    if c == 0.0 {
        notes.push(
            "c' = 0: FS does not depend on depth; FS = tan φ' / tan β for a dry slope.".into(),
        );
    }
    if kh > 0.0 {
        notes.push("Pseudo-static: kh·W acts horizontally out of the slope at every point.".into());
    }
    notes.push("Required FS after SNI 8460:2017: 1.25 to ≥ 2.0 by the uncertainty and the cost of failure; 1.5 is usual for permanent slopes, 1.1 under the seismic load.".into());
    notes.push(PRELIMINARY_NOTE.into());
    let status = classify(fs, kh > 0.0);
    let calc = Calc {
        summary: vec![
            item("FS", opt(rnd(Some(fs), 3)), ""),
            item("Required FS", float(req), ""),
        ],
        values: vec![
            item("Slope angle β", float(beta), "°"),
            item("Depth z", float(z), "m"),
            item("Water height ratio m", float(m), ""),
            item(
                "Pore pressure u on the plane",
                opt(rnd(Some(res.u), 4)),
                "kPa",
            ),
            item(
                "Effective normal stress σ'n",
                opt(rnd(Some(res.sigma_n_eff), 4)),
                "kPa",
            ),
            item("Driving shear stress τ", opt(rnd(Some(res.tau), 4)), "kPa"),
            item("Class", s(status), ""),
        ],
        tables: vec![],
        charts,
        notes,
        method: "Infinite slope with seepage parallel to the slope (Das)".into(),
        lab: None,
    };
    let mut out = into_map(calc.to_value());
    out.insert(
        "checks".into(),
        json!([{"check": "Factor of safety", "case": if kh > 0.0 { "Seismic" } else { "Static" },
                "value": opt(rnd(Some(fs), 3)), "unit": "", "required": format!("≥ {}", crate::calcbase::fmt_g(req)),
                "ok": fs >= req}]),
    );
    out.insert("standards".into(), standards(&[STANDARDS[0], STANDARDS[4]]));
    out.insert("status".into(), s(if fs >= req { "pass" } else { "fail" }));
    out.insert("classification".into(), s(status));
    Ok(Value::Object(out))
}

fn into_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

// --------------------------------------------------------------------------- (b) circular slips

/// One horizontal soil layer of the circular analysis.
#[derive(Debug, Clone, Copy)]
pub struct SoilLayer {
    pub bottom: f64,
    pub gamma: f64,
    pub gamma_sat: f64,
    pub c: f64,
    pub phi: f64,
    pub tanphi: f64,
}

/// One slice of a slip circle.
#[derive(Debug, Clone, Copy)]
struct Slice {
    x: f64,
    b: f64,
    h: f64,
    alpha: f64,
    w: f64,
    ws: f64,
    yg: f64,
    u: f64,
    c: f64,
    tanphi: f64,
    yb: f64,
    phi: f64,
}

/// The slope model: ground, layers, pore pressure, surcharge and seismic coefficient.
struct Model {
    ground: Vec<Point>,
    layers: Vec<SoilLayer>,
    phreatic: Option<Vec<Point>>,
    ru: f64,
    q: f64,
    q_from: f64,
    kh: f64,
    /// The ground extended flat far beyond its ends.
    ext: Vec<Point>,
}

/// `Model.interp`: the polyline's y at x, flat beyond its ends.
fn interp(pts: &[Point], x: f64) -> f64 {
    if x <= pts[0].0 {
        return pts[0].1;
    }
    // The first segment whose right end is at or beyond x, as the Python linear scan finds it
    // (x increases strictly along every polyline, so a binary search finds the same segment).
    let i = 1 + pts[1..].partition_point(|p| p.0 < x);
    if i >= pts.len() {
        return pts[pts.len() - 1].1;
    }
    let ((x0, y0), (x1, y1)) = (pts[i - 1], pts[i]);
    if x1 > x0 {
        y0 + (y1 - y0) * (x - x0) / (x1 - x0)
    } else {
        y1
    }
}

impl Model {
    fn new(
        ground: Vec<Point>,
        layers: Vec<SoilLayer>,
        phreatic: Option<Vec<Point>>,
        ru: f64,
        q: f64,
        q_from: f64,
        kh: f64,
    ) -> Model {
        let (first, last) = (ground[0], ground[ground.len() - 1]);
        let span = last.0 - first.0;
        let mut ext = vec![(first.0 - 50.0 * span, first.1)];
        ext.extend(ground.iter().copied());
        ext.push((last.0 + 50.0 * span, last.1));
        Model {
            ground,
            layers,
            phreatic,
            ru,
            q,
            q_from,
            kh,
            ext,
        }
    }

    fn y_ground(&self, x: f64) -> f64 {
        interp(&self.ground, x)
    }

    fn y_water(&self, x: f64) -> Option<f64> {
        self.phreatic.as_ref().map(|p| interp(p, x))
    }

    fn layer_at(&self, y: f64) -> &SoilLayer {
        self.layers
            .iter()
            .find(|l| y >= l.bottom)
            .unwrap_or(&self.layers[self.layers.len() - 1])
    }

    /// Weight per unit width of the soil column between yb and ys at x.
    fn column_weight(&self, x: f64, yb: f64, ys: f64) -> f64 {
        let yw = self.y_water(x);
        let mut w = 0.0;
        let mut top = ys;
        for layer in &self.layers {
            let bot = pmax(layer.bottom, yb);
            if top <= bot {
                if layer.bottom <= yb {
                    break;
                }
                continue;
            }
            match yw {
                Some(yw) if yw > bot => {
                    if yw >= top {
                        w += layer.gamma_sat * (top - bot);
                    } else {
                        w += layer.gamma * (top - yw) + layer.gamma_sat * (yw - bot);
                    }
                }
                _ => w += layer.gamma * (top - bot),
            }
            top = bot;
            if layer.bottom <= yb {
                break;
            }
        }
        w
    }

    /// x of the points where the lower half of the circle crosses the ground.
    fn intersections(&self, xc: f64, yc: f64, r: f64) -> Vec<f64> {
        let mut xs: Vec<f64> = Vec::new();
        for seg in self.ext.windows(2) {
            let ((x0, y0), (x1, y1)) = (seg[0], seg[1]);
            let (dx, dy) = (x1 - x0, y1 - y0);
            let (fx, fy) = (x0 - xc, y0 - yc);
            let a = dx * dx + dy * dy;
            let b = 2.0 * (fx * dx + fy * dy);
            let cc = fx * fx + fy * fy - r * r;
            let disc = b * b - 4.0 * a * cc;
            if disc < 0.0 || a == 0.0 {
                continue;
            }
            let sq = disc.sqrt();
            for t in [(-b - sq) / (2.0 * a), (-b + sq) / (2.0 * a)] {
                if (0.0..=1.0).contains(&t) {
                    let y = y0 + t * dy;
                    if y <= yc + 1e-9 {
                        xs.push(x0 + t * dx);
                    }
                }
            }
        }
        xs.sort_by(py_cmp);
        xs
    }

    /// (x_left, x_right, max depth) of the deepest part of the circle below the ground.
    fn slip_range(&self, xc: f64, yc: f64, r: f64) -> Option<(f64, f64, f64)> {
        let xs = self.intersections(xc, yc, r);
        let mut best: Option<(f64, f64, f64)> = None;
        for w in xs.windows(2) {
            let (xl, xr) = (w[0], w[1]);
            if xr - xl < 1e-6 {
                continue;
            }
            let xm = (xl + xr) / 2.0;
            let arc = yc - pmax(0.0, r * r - pw(xm - xc, 2.0)).sqrt();
            let mut depth = 0.0;
            for k in 1..8 {
                let x = xl + (xr - xl) * k as f64 / 8.0;
                depth = pmax(
                    depth,
                    self.y_ground(x) - (yc - pmax(0.0, r * r - pw(x - xc, 2.0)).sqrt()),
                );
            }
            if self.y_ground(xm) - arc > 0.0 && best.is_none_or(|b| depth > b.2) {
                best = Some((xl, xr, depth));
            }
        }
        best
    }

    fn slices(&self, xc: f64, yc: f64, r: f64, xl: f64, xr: f64, n: usize) -> Vec<Slice> {
        let mut out = Vec::with_capacity(n);
        let b = (xr - xl) / n as f64;
        for i in 0..n {
            let x0 = xl + i as f64 * b;
            let x1 = x0 + b;
            let xm = x0 + b / 2.0;
            let yb = yc - pmax(0.0, r * r - pw(xm - xc, 2.0)).sqrt();
            let ys = self.y_ground(xm);
            let h = ys - yb;
            if h <= 0.0 {
                continue;
            }
            // base angle from the chord of the arc across the slice
            let yb0 = yc - pmax(0.0, r * r - pw(x0 - xc, 2.0)).sqrt();
            let yb1 = yc - pmax(0.0, r * r - pw(x1 - xc, 2.0)).sqrt();
            let alpha = (yb1 - yb0).atan2(b);
            let w_soil = self.column_weight(xm, yb, ys) * b;
            let w_q = if self.q > 0.0 && xm >= self.q_from {
                self.q * b
            } else {
                0.0
            };
            let layer = self.layer_at(yb);
            let u = if self.phreatic.is_some() {
                let yw = self.y_water(xm).unwrap_or(f64::NEG_INFINITY);
                GAMMA_W * pmax(0.0, yw - yb)
            } else {
                self.ru * w_soil / b
            };
            out.push(Slice {
                x: xm,
                b,
                h,
                alpha,
                w: w_soil + w_q,
                ws: w_soil,
                yg: (ys + yb) / 2.0,
                u,
                c: layer.c,
                tanphi: layer.tanphi,
                yb,
                phi: layer.phi,
            });
        }
        out
    }

    /// (FS Bishop, FS ordinary, number of slices with m_alpha < 0.2), or `None` when nothing
    /// drives the slip.
    fn factor(&self, sl: &[Slice], yc: f64, r: f64) -> CalcResult<Option<(f64, f64, usize)>> {
        let mut drive = 0.0;
        let mut ordinary = 0.0;
        for s in sl {
            let (sa, ca) = (s.alpha.sin(), s.alpha.cos());
            drive += s.w * sa + self.kh * s.ws * (yc - s.yg) / r;
            let n_eff = s.w * ca - self.kh * s.ws * sa - s.u * s.b / ca;
            ordinary += s.c * s.b / ca + pmax(0.0, n_eff) * s.tanphi;
        }
        if drive <= 1e-9 {
            return Ok(None);
        }
        let fs_o = ordinary / drive;
        let mut fs = pmax(fs_o, 0.05);
        let mut low = 0;
        for _ in 0..60 {
            let mut resist = 0.0;
            low = 0;
            for s in sl {
                let (sa, ca) = (s.alpha.sin(), s.alpha.cos());
                let mut m_a = ca + div(sa * s.tanphi, fs)?;
                if m_a < 0.2 {
                    low += 1;
                    m_a = 0.2;
                }
                resist += (s.c * s.b + pmax(0.0, s.w - s.u * s.b) * s.tanphi) / m_a;
            }
            let new = resist / drive;
            if (new - fs).abs() < 1e-5 {
                fs = new;
                break;
            }
            fs = new;
        }
        Ok(Some((fs, fs_o, low)))
    }
}

/// A tried slip circle and its factors of safety.
#[derive(Debug, Clone, Copy)]
struct Circle {
    xc: f64,
    yc: f64,
    r: f64,
    fs: f64,
    fs_ord: f64,
    low: usize,
    xl: f64,
    xr: f64,
}

/// `_points`: a polyline from a table of {x, y} rows or from text "x y; x y".
fn points(rows: Option<&Value>, label: &str, min_points: usize) -> CalcResult<Vec<Point>> {
    let parsed: Vec<Map<String, Value>>;
    let items: Vec<&Map<String, Value>> = match rows {
        Some(Value::String(text)) => {
            let text = text.replace('\n', ";");
            parsed = text
                .split(';')
                .filter(|p| !py_strip(p).is_empty())
                .map(|p| {
                    let replaced = p.replace(',', " ");
                    let mut row = Map::new();
                    for (k, v) in ["x", "y"].iter().zip(py_split(&replaced)) {
                        row.insert((*k).into(), Value::String(v.to_string()));
                    }
                    row
                })
                .collect();
            parsed.iter().collect()
        }
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    let mut pts: Vec<Point> = Vec::new();
    for row in items {
        let (x, y) = (num(row.get("x")), num(row.get("y")));
        match (x, y) {
            (None, None) => continue,
            (Some(x), Some(y)) => pts.push((x, y)),
            _ => return err(format!("{label}: every point needs x and y")),
        }
    }
    if pts.len() < min_points {
        return err(format!("{label}: enter at least {min_points} points"));
    }
    if pts.windows(2).any(|w| w[1].0 <= w[0].0) {
        return err(format!("{label}: x must increase from left to right"));
    }
    Ok(pts)
}

/// `_geometry`: the ground polyline and (x_toe, y_toe, x_crest, y_crest).
fn geometry(inputs: &Data) -> CalcResult<(Vec<Point>, f64, f64, f64, f64)> {
    if choice(inputs, "geometry", "simple") == "points" {
        let ground = points(inputs.get("surface"), "Ground surface", 3)?;
        if ground.len() > 30 {
            return err("Ground surface: at most 30 points");
        }
        let ys: Vec<f64> = ground.iter().map(|p| p.1).collect();
        let first_max = |v: &[f64]| v[1..].iter().fold(v[0], |m, x| if *x > m { *x } else { m });
        let y_top = first_max(&ys);
        let i_crest = ys.iter().position(|y| *y == y_top).unwrap_or(0);
        let low = ys[..=i_crest]
            .iter()
            .skip(1)
            .fold(ys[0], |m, x| if *x < m { *x } else { m });
        let i_toe = (0..=i_crest).filter(|&i| ys[i] == low).max().unwrap_or(0);
        if i_crest <= i_toe || y_top - ys[i_toe] < 0.5 {
            return err(
                "Ground surface: enter the slope from the toe (left, low) to the crest (right, high)",
            );
        }
        return Ok((
            ground.clone(),
            ground[i_toe].0,
            ground[i_toe].1,
            ground[i_crest].0,
            y_top,
        ));
    }
    let n = |key: &str, label: &str, default: Option<f64>, lo: f64, hi: f64| {
        need(inputs, key, label, default, Some(lo), Some(hi))
    };
    let h = n("H", "Slope height H", None, 0.5, 200.0)?;
    let beta = n("beta", "Slope angle β", None, 5.0, 85.0)?;
    let bench_w = n("bench_w", "Bench width", Some(0.0), 0.0, 100.0)?;
    let bench_h = n(
        "bench_h",
        "Bench height above the toe",
        Some(h / 2.0),
        0.0,
        h,
    )?;
    let run = 1.0 / radians(beta).tan();
    let x_toe = pmax(h, 5.0);
    let tail = pmax(h * 1.5, 10.0);
    if bench_w > 0.0 && 0.0 < bench_h && bench_h < h {
        let x1 = x_toe + bench_h * run;
        let x2 = x1 + bench_w;
        let x_crest = x2 + (h - bench_h) * run;
        let ground = vec![
            (0.0, 0.0),
            (x_toe, 0.0),
            (x1, bench_h),
            (x2, bench_h),
            (x_crest, h),
            (x_crest + tail, h),
        ];
        return Ok((ground, x_toe, 0.0, x_crest, h));
    }
    let x_crest = x_toe + h * run;
    let ground = vec![(0.0, 0.0), (x_toe, 0.0), (x_crest, h), (x_crest + tail, h)];
    Ok((ground, x_toe, 0.0, x_crest, h))
}

/// `_layers`: soil layers from the top down.
fn layers(inputs: &Data) -> CalcResult<Vec<SoilLayer>> {
    let rows: Vec<&Map<String, Value>> = match inputs.get("layers") {
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(Value::as_object)
            .filter(|r| {
                ["gamma", "c", "phi"]
                    .iter()
                    .any(|k| num(r.get(*k)).is_some())
            })
            .collect(),
        _ => Vec::new(),
    };
    if rows.is_empty() {
        return err("Add at least one soil layer");
    }
    if rows.len() > MAX_LAYERS {
        return err("At most 5 soil layers");
    }
    let mut out: Vec<SoilLayer> = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        let label = format!("Soil layers row {}", i + 1);
        let gamma = need(
            r,
            "gamma",
            &format!("{label}, γ (kN/m³)"),
            None,
            Some(10.0),
            Some(26.0),
        )?;
        let gamma_sat = need(
            r,
            "gamma_sat",
            &format!("{label}, γsat (kN/m³)"),
            Some(gamma + 1.0),
            Some(GAMMA_W + 0.1),
            Some(27.0),
        )?;
        let c = need(
            r,
            "c",
            &format!("{label}, c' (kPa)"),
            Some(0.0),
            Some(0.0),
            Some(1000.0),
        )?;
        let phi = need(
            r,
            "phi",
            &format!("{label}, φ' (°)"),
            Some(0.0),
            Some(0.0),
            Some(50.0),
        )?;
        if c == 0.0 && phi == 0.0 {
            return err("Each soil layer needs c' or φ'");
        }
        let bottom = match val(
            r,
            "bottom",
            &format!("{label}, Bottom elevation (m)"),
            None,
            None,
            None,
            false,
        )? {
            Some(b) => b,
            None => {
                if i < rows.len() - 1 {
                    return err("Enter the bottom elevation of every soil layer except the last");
                }
                f64::NEG_INFINITY
            }
        };
        out.push(SoilLayer {
            bottom,
            gamma,
            gamma_sat,
            c,
            phi,
            tanphi: radians(phi).tan(),
        });
    }
    if out.windows(2).any(|w| w[1].bottom >= w[0].bottom) {
        return err("Soil layers: list them from the top down with decreasing bottom elevations");
    }
    if let Some(last) = out.last_mut() {
        last.bottom = f64::NEG_INFINITY;
    }
    Ok(out)
}

/// The fixed parts of the circle search.
struct Search<'a> {
    model: &'a Model,
    y_floor: f64,
    min_depth: f64,
    y_crest: f64,
    h: f64,
    span: f64,
    x_toe: f64,
    y_toe: f64,
}

/// Slices per circle during the search; the critical circle is recomputed with n_slices.
const N_SEARCH: usize = 24;

impl Search<'_> {
    fn evaluate(&self, xc: f64, yc: f64, r: f64, n: usize) -> CalcResult<Option<Circle>> {
        if yc - r < self.y_floor - 1e-6 {
            return Ok(None);
        }
        let Some((xl, xr, depth)) = self.model.slip_range(xc, yc, r) else {
            return Ok(None);
        };
        if depth < self.min_depth {
            return Ok(None);
        }
        let sl = self.model.slices(xc, yc, r, xl, xr, n);
        if sl.is_empty() {
            return Ok(None);
        }
        let Some((fs, fs_ord, low)) = self.model.factor(&sl, yc, r)? else {
            return Ok(None);
        };
        Ok(Some(Circle {
            xc,
            yc,
            r,
            fs,
            fs_ord,
            low,
            xl,
            xr,
        }))
    }

    fn radii(&self, xc: f64, yc: f64, n: usize) -> Vec<f64> {
        let top = self.y_crest - 0.1 * self.h;
        let bottom = pmax(self.y_floor, yc - 10.0 * self.span);
        let mut out: Vec<f64> = (0..n)
            .map(|k| yc - (bottom + (top - bottom) * k as f64 / (n - 1) as f64))
            .collect();
        out.push(py_hypot(xc - self.x_toe, yc - self.y_toe)); // through the toe
        out.retain(|r| *r > 0.1);
        out
    }

    /// Every circle of every centre (rows ys, columns xs) in the Python order; with `grid`,
    /// the minimum FS of each centre is recorded in insertion order.
    fn search(
        &self,
        xs: &[f64],
        ys: &[f64],
        n_r: usize,
        mut grid: Option<&mut Vec<((usize, usize), f64)>>,
        found: &mut Vec<Circle>,
    ) -> CalcResult<()> {
        for (j, &yc) in ys.iter().enumerate() {
            for (i, &xc) in xs.iter().enumerate() {
                let mut best: Option<f64> = None;
                for r in self.radii(xc, yc, n_r) {
                    if let Some(res) = self.evaluate(xc, yc, r, N_SEARCH)? {
                        found.push(res);
                        if best.is_none_or(|b| res.fs < b) {
                            best = Some(res.fs);
                        }
                    }
                }
                if let (Some(g), Some(b)) = (grid.as_deref_mut(), best) {
                    g.push(((i, j), b));
                }
            }
        }
        Ok(())
    }
}

/// `min(found, key=FS)`: the first circle with the lowest FS.
fn lowest(found: &[Circle]) -> Circle {
    let mut best = found[0];
    for c in &found[1..] {
        if c.fs < best.fs {
            best = *c;
        }
    }
    best
}

/// Order of Python's `sorted` on floats (equal values, -0.0 and 0.0 included, keep their order).
fn py_cmp(a: &f64, b: &f64) -> std::cmp::Ordering {
    a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
}

fn distance(a: &Circle, b: &Circle) -> f64 {
    (a.xc - b.xc).abs() + (a.yc - b.yc).abs() + (a.r - b.r).abs()
}

fn circular(inputs: &Data) -> CalcResult<Value> {
    let t0 = Instant::now();
    let (ground, x_toe, y_toe, x_crest, y_crest) = geometry(inputs)?;
    let h = y_crest - y_toe;
    let layers = layers(inputs)?;
    let water = choice(inputs, "water", "none");
    let mut phreatic: Option<Vec<Point>> = None;
    let mut ru = 0.0;
    if water == "phreatic" {
        phreatic = Some(points(inputs.get("phreatic"), "Phreatic line", 2)?);
    } else if water == "ru" {
        ru = need(
            inputs,
            "ru",
            "Pore pressure ratio ru",
            None,
            Some(0.0),
            Some(0.9),
        )?;
    }
    let n = |key: &str, label: &str, default: Option<f64>, lo: f64, hi: f64| {
        need(inputs, key, label, default, Some(lo), Some(hi))
    };
    let q = n("q", "Surcharge on the crest q", Some(0.0), 0.0, 500.0)?;
    let q_off = n(
        "q_offset",
        "Surcharge starts behind the crest at",
        Some(0.0),
        0.0,
        200.0,
    )?;
    let kh = n("kh", "Seismic coefficient kh", Some(0.0), 0.0, 0.6)?;
    let n_sl = n("n_slices", "Number of slices", Some(40.0), 30.0, 50.0)?.trunc() as usize;
    let depth_lim = n(
        "depth_limit",
        "Maximum depth of the slip below the toe",
        Some(pmax(h, 3.0)),
        0.0,
        500.0,
    )?;
    let req = n(
        "fs_req",
        "Required FS",
        Some(if kh > 0.0 { 1.1 } else { 1.5 }),
        1.0,
        3.0,
    )?;
    let model = Model::new(
        ground.clone(),
        layers.clone(),
        phreatic.clone(),
        ru,
        q,
        x_crest + q_off,
        kh,
    );

    let span = pmax(x_crest - x_toe, h);
    let y_floor = y_toe - depth_lim;
    let search = Search {
        model: &model,
        y_floor,
        min_depth: pmax(0.3, 0.05 * h),
        y_crest,
        h,
        span,
        x_toe,
        y_toe,
    };

    let (nx, ny) = (10usize, 10usize);
    let (gx0, gx1) = (x_toe - 0.3 * span, x_crest + 0.3 * span);
    let (gy0, gy1) = (y_crest + 0.1 * h, y_crest + 1.6 * span);
    let gxs: Vec<f64> = (0..nx)
        .map(|i| gx0 + (gx1 - gx0) * i as f64 / (nx - 1) as f64)
        .collect();
    let gys: Vec<f64> = (0..ny)
        .map(|j| gy0 + (gy1 - gy0) * j as f64 / (ny - 1) as f64)
        .collect();
    let mut grid: Vec<((usize, usize), f64)> = Vec::new();
    let mut found: Vec<Circle> = Vec::new();
    search.search(&gxs, &gys, 10, Some(&mut grid), &mut found)?;
    if found.is_empty() {
        return err("No slip circle found; check the geometry and the maximum slip depth");
    }
    let mut best = lowest(&found);
    let (mut dx, mut dy) = ((gx1 - gx0) / (nx - 1) as f64, (gy1 - gy0) / (ny - 1) as f64);
    let mut passes = 0;
    while t0.elapsed().as_secs_f64() < SEARCH_BUDGET_S && passes < 3 {
        passes += 1;
        let xs: Vec<f64> = [-2.0, -1.0, 0.0, 1.0, 2.0]
            .iter()
            .map(|k| best.xc + dx * k / 2.0)
            .collect();
        let ys: Vec<f64> = [-2.0, -1.0, 0.0, 1.0, 2.0]
            .iter()
            .map(|k| best.yc + dy * k / 2.0)
            .filter(|y| *y > y_crest)
            .collect();
        search.search(&xs, &ys, 14, None, &mut found)?;
        best = lowest(&found);
        dx /= 2.0;
        dy /= 2.0;
    }
    let elapsed = t0.elapsed().as_secs_f64();

    // The best candidates again with the chosen number of slices; then distinct next circles.
    let mut ranked = found.clone();
    ranked.sort_by(|a, b| py_cmp(&a.fs, &b.fs));
    let mut pool: Vec<Circle> = Vec::new();
    for cand in &ranked {
        if pool.len() >= 40 {
            break;
        }
        let distinct = pool.last().is_none_or(|o| distance(cand, o) > 0.15 * span);
        if distinct || pool.len() < 12 {
            if let Some(again) = search.evaluate(cand.xc, cand.yc, cand.r, n_sl)? {
                pool.push(again);
            }
        }
    }
    pool.sort_by(|a, b| py_cmp(&a.fs, &b.fs));
    let crit = pool.first().copied().unwrap_or(best);
    let sl = model.slices(crit.xc, crit.yc, crit.r, crit.xl, crit.xr, n_sl);
    let mut others: Vec<Circle> = Vec::new();
    for cand in pool.iter().skip(1) {
        if std::iter::once(&crit)
            .chain(others.iter())
            .all(|o| distance(cand, o) > 0.15 * span)
        {
            others.push(*cand);
        }
        if others.len() == 4 {
            break;
        }
    }

    let (fs, fs_o) = (crit.fs, crit.fs_ord);
    let status = classify(fs, kh > 0.0);
    let mut notes: Vec<String> = vec![
        "Simplified Bishop: moment equilibrium about the circle centre with vertical slice equilibrium; interslice shear ignored.".into(),
        "Ordinary method of slices (Fellenius) shown for comparison; it is usually lower than Bishop.".into(),
        "Grid search: centres on a 10 × 10 grid refined around the minimum; for each centre, radii from just below the crest down to the depth limit and the circle through the toe.".into(),
        "Required FS after SNI 8460:2017: 1.25 to ≥ 2.0 by the uncertainty and the cost of failure; 1.5 is usual for permanent slopes, 1.1 under the seismic load.".into(),
    ];
    if phreatic.is_some() {
        notes.push("Pore pressure from the phreatic line: u = γw × vertical depth below the line (hydrostatic).".into());
    } else if ru > 0.0 {
        notes.push(
            "Pore pressure from ru: u = ru × vertical total stress at the slice base.".into(),
        );
    }
    if kh > 0.0 {
        notes.push("Pseudo-static: kh·W acts horizontally at each slice centroid, out of the slope; surcharge inertia ignored.".into());
    }
    if q > 0.0 {
        notes.push("Surcharge acts on the crest from the given distance behind the crest edge to the right.".into());
    }
    if crit.low > 0 {
        notes.push("Some slices of the critical circle have m_α < 0.2 (steep base near the toe); Bishop may be unreliable there; check with another method.".into());
    }
    if crit.yc - crit.r <= y_floor + 0.02 * h {
        notes.push("The critical circle reaches the depth limit; deeper slips may be more critical. Increase the depth limit if the ground allows it.".into());
    }
    let near_edge = crit.xc <= gx0 + 1e-6 || crit.xc >= gx1 - 1e-6 || crit.yc >= gy1 - 1e-6;
    if near_edge {
        notes.push("The critical centre is at the edge of the search grid; the true minimum may lie outside it.".into());
    }
    notes.push(
        "Tension cracks, external water in front of the toe and reinforcement are not modelled."
            .into(),
    );
    notes.push(PRELIMINARY_NOTE.into());

    let mut slice_rows: Vec<Vec<Value>> = Vec::with_capacity(sl.len());
    for (i, s) in sl.iter().enumerate() {
        let m_alpha = s.alpha.cos() + div(s.alpha.sin() * s.tanphi, fs)?;
        slice_rows.push(vec![
            int(i as i64 + 1),
            cell(s.x),
            cell(s.b),
            cell(s.h),
            cell(degrees(s.alpha)),
            cell(s.w),
            cell(s.u),
            cell(s.c),
            cell(s.phi),
            cell(m_alpha),
        ]);
    }
    let circle_rows: Vec<Vec<Value>> = std::iter::once(&crit)
        .chain(others.iter())
        .enumerate()
        .map(|(k, r)| {
            vec![
                int(k as i64 + 1),
                cell(r.xc),
                cell(r.yc),
                cell(r.r),
                cell(r.fs),
                cell(r.fs_ord),
                cell(r.xl),
                cell(r.xr),
            ]
        })
        .collect();
    let grid_at = |i: usize, j: usize| {
        grid.iter()
            .find(|((gi, gj), _)| *gi == i && *gj == j)
            .map(|(_, v)| *v)
    };
    let grid_rows: Vec<Vec<Value>> = (0..ny)
        .rev()
        .map(|j| {
            let mut row = vec![cell(gys[j])];
            row.extend((0..nx).map(|i| opt(grid_at(i, j).and_then(|v| rnd(Some(v), 3)))));
            row
        })
        .collect();
    let grid_columns: Vec<String> = std::iter::once("Centre y (m) / x (m)".to_string())
        .chain(gxs.iter().map(|x| format!("{x:.1}")))
        .collect();
    let grid_columns: Vec<&str> = grid_columns.iter().map(String::as_str).collect();
    let tables = vec![
        table(
            "Critical and next circles",
            &[
                "No.",
                "Centre x (m)",
                "Centre y (m)",
                "Radius R (m)",
                "FS Bishop",
                "FS ordinary",
                "Entry x (m)",
                "Exit x (m)",
            ],
            circle_rows,
            Some(&["No.", "FS Bishop", "FS ordinary"]),
            None,
        ),
        table(
            "Minimum FS for each grid centre (Bishop)",
            &grid_columns,
            grid_rows,
            None,
            None,
        ),
        table(
            "Slices of the critical circle",
            &[
                "Slice", "x (m)", "b (m)", "h (m)", "α (°)", "W (kN/m)", "u (kPa)", "c' (kPa)",
                "φ' (°)", "m_α",
            ],
            slice_rows,
            Some(&["Slice", "α (°)", "W (kN/m)", "u (kPa)"]),
            None,
        ),
    ];
    let grid_pts: Vec<Value> = grid
        .iter()
        .map(|((i, j), v)| {
            json!([
                opt(rnd(Some(gxs[*i]), 4)),
                opt(rnd(Some(gys[*j]), 4)),
                opt(rnd(Some(*v), 4))
            ])
        })
        .collect();
    let charts = vec![
        json!({"title": "Minimum FS of the grid centres", "kind": "value",
                             "x": axis("Centre x (m)", false, false), "y": axis("Centre y (m)", false, false),
                             "points": grid_pts, "value_label": "FS Bishop"}),
    ];

    let section = section(&SectionIn {
        model: &model,
        ground: &ground,
        layers: &layers,
        phreatic: phreatic.as_deref(),
        crit: &crit,
        others: &others,
        sl: &sl,
        y_floor,
        q,
        q_from: x_crest + q_off,
        gxs: &gxs,
        gys: &gys,
    });
    let r4 = |x: f64| opt(rnd(Some(x), 4));
    let calc = Calc {
        summary: vec![
            item("FS Bishop", opt(rnd(Some(fs), 3)), ""),
            item("FS ordinary", opt(rnd(Some(fs_o), 3)), ""),
            item("Required FS", float(req), ""),
        ],
        values: vec![
            item("Slope height H", r4(h), "m"),
            item("Critical centre x", r4(crit.xc), "m"),
            item("Critical centre y", r4(crit.yc), "m"),
            item("Radius R", r4(crit.r), "m"),
            item("Entry x", r4(crit.xl), "m"),
            item("Exit x", r4(crit.xr), "m"),
            item("Circles tried", int(found.len() as i64), ""),
            item("Search time", opt(rnd(Some(elapsed), 2)), "s"),
            item("Class", s(status), ""),
        ],
        tables,
        charts,
        notes,
        method: "Simplified Bishop (1955) circular slip with grid search; ordinary method of slices for comparison".into(),
        lab: None,
    };
    let mut out = into_map(calc.to_value());
    out.insert("section".into(), section);
    out.insert(
        "checks".into(),
        json!([{"check": "Factor of safety (Bishop)", "case": if kh > 0.0 { "Seismic" } else { "Static" },
                "value": opt(rnd(Some(fs), 3)), "unit": "", "required": format!("≥ {}", crate::calcbase::fmt_g(req)),
                "ok": fs >= req}]),
    );
    out.insert("standards".into(), standards(&STANDARDS));
    out.insert("status".into(), s(if fs >= req { "pass" } else { "fail" }));
    out.insert("classification".into(), s(status));
    Ok(Value::Object(out))
}

fn pt(x: f64, y: f64) -> Value {
    json!([float(r3(x)), float(r3(y))])
}

struct SectionIn<'a> {
    model: &'a Model,
    ground: &'a [Point],
    layers: &'a [SoilLayer],
    phreatic: Option<&'a [Point]>,
    crit: &'a Circle,
    others: &'a [Circle],
    sl: &'a [Slice],
    y_floor: f64,
    q: f64,
    q_from: f64,
    gxs: &'a [f64],
    gys: &'a [f64],
}

fn section(a: &SectionIn<'_>) -> Value {
    let model = a.model;
    let ground = a.ground;
    let crit = a.crit;
    let (x0, x1) = (ground[0].0, ground[ground.len() - 1].0);
    let first_min = ground[1..]
        .iter()
        .fold(ground[0].1, |m, p| if p.1 < m { p.1 } else { m });
    let y_min = pmin(pmin(first_min, crit.yc - crit.r), a.y_floor) - 1.0;
    let first_max = ground[1..]
        .iter()
        .fold(ground[0].1, |m, p| if p.1 > m { p.1 } else { m });
    let top_limit = first_max + 1.0;
    let mut polys: Vec<Value> = Vec::new();
    for (k, layer) in a.layers.iter().enumerate() {
        let top = if k == 0 {
            top_limit
        } else {
            a.layers[k - 1].bottom
        };
        let bot = pmax(layer.bottom, y_min);
        if top <= bot {
            continue;
        }
        let mut xs: Vec<f64> = vec![x0, x1];
        xs.extend(ground.iter().map(|p| p.0));
        for w in ground.windows(2) {
            let ((ax, ay), (bx, by)) = (w[0], w[1]);
            for level in [top, bot] {
                if (ay - level) * (by - level) < 0.0 {
                    xs.push(ax + (level - ay) / (by - ay) * (bx - ax));
                }
            }
        }
        xs.sort_by(py_cmp);
        xs.dedup_by(|b, a| a == b);
        let mut pts: Vec<Value> = xs
            .iter()
            .map(|&x| pt(x, pmin(pmax(model.y_ground(x), bot), top)))
            .collect();
        pts.push(pt(x1, bot));
        pts.push(pt(x0, bot));
        polys.push(json!({"role": format!("layer{}", k % 5), "points": pts}));
    }
    let mut lines: Vec<Value> = vec![
        json!({"role": "ground", "points": ground.iter().map(|p| pt(p.0, p.1)).collect::<Vec<_>>()}),
    ];
    if let Some(ph) = a.phreatic {
        lines.push(
            json!({"role": "water", "points": ph.iter().map(|p| pt(p.0, p.1)).collect::<Vec<_>>()}),
        );
    }
    let arc = |c: &Circle| -> Vec<Value> {
        let steps = 48.0;
        let a0 = (model.y_ground(c.xl) - c.yc).atan2(c.xl - c.xc);
        let a1 = (model.y_ground(c.xr) - c.yc).atan2(c.xr - c.xc);
        (0..=48)
            .map(|k| {
                let ang = a0 + (a1 - a0) * k as f64 / steps;
                pt(c.xc + c.r * ang.cos(), c.yc + c.r * ang.sin())
            })
            .collect()
    };
    for o in a.others {
        lines.push(json!({"role": "circle2", "points": arc(o)}));
    }
    for sc in a.sl {
        let xe = sc.x - sc.b / 2.0;
        lines.push(json!({"role": "slice", "points": [pt(xe, sc.yb), pt(xe, model.y_ground(xe))]}));
    }
    let crit_arc = arc(crit);
    let centre = pt(crit.xc, crit.yc);
    lines.push(json!({"role": "circle", "points": crit_arc.clone()}));
    lines.push(json!({"role": "radius", "points": [centre.clone(), crit_arc[0].clone()]}));
    lines.push(
        json!({"role": "radius", "points": [centre.clone(), crit_arc[crit_arc.len() - 1].clone()]}),
    );
    let mut marks: Vec<Value> = vec![json!({"role": "centre", "at": centre.clone()})];
    for &x in a.gxs {
        for &y in a.gys {
            marks.push(json!({"role": "grid", "at": pt(x, y)}));
        }
    }
    let mut arrows: Vec<Value> = Vec::new();
    if a.q > 0.0 {
        for k in 0..4 {
            let x = a.q_from + (x1 - a.q_from) * (k as f64 + 0.5) / 4.0;
            if x < x1 {
                let y = model.y_ground(x);
                arrows.push(json!({"role": "load", "from": pt(x, y + 1.2), "to": pt(x, y),
                                   "label": if k == 0 { "q" } else { "" },
                                   "value": if k == 0 { float(a.q) } else { Value::Null }, "unit": "kPa"}));
            }
        }
    }
    let labels = vec![json!({"at": centre, "text": format!("FS = {:.3}", crit.fs)})];
    json!({"polygons": polys, "lines": lines, "marks": marks, "arrows": arrows, "labels": labels})
}

/// `eng_slope.analyse`: infinite slope (`mode = "infinite"`) or circular slips (`"circular"`,
/// the default).
pub fn analyse(inputs: &Data) -> CalcResult<Value> {
    match choice(inputs, "mode", "circular").as_str() {
        "infinite" => infinite(inputs),
        "circular" => circular(inputs),
        _ => err("Choose the infinite slope or the circular slip method"),
    }
}

#[cfg(test)]
#[path = "slope_tests.rs"]
mod tests;
