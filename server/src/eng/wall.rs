//! Retaining wall stability, static and pseudo-static seismic (port of `backend/app/eng_wall.py`).
//!
//! SI units: m, kPa, kN/m3, forces and moments per metre run of wall.
//!
//! Geometry: x = 0 at the toe tip, y = 0 at the underside of the base. The base slab spans 0..B
//! with B = toe + stem bottom thickness + heel. The stem stands on the base; its back face may be
//! battered (gravity walls), its front face takes up the rest of the taper.
//!
//! Earth pressure acts on a "pressure plane":
//! * Rankine: the vertical plane through the heel end, from the base underside up to the sloping
//!   ground surface (Das). The soil between the stem and this plane moves with the wall. With
//!   c' > 0 the active pressure behind sloping ground follows Mazindrani & Ganjali (1997);
//!   tension is set to zero.
//! * Coulomb: the plane from the heel corner to the top of the stem back, with wall friction
//!   delta; c' is ignored (conservative).
//!
//! Seismic: Mononobe-Okabe K_AE; the increment over the static thrust acts at 0.6 H (Seed &
//! Whitman 1970); wall and soil-on-wall inertia kh W, weights times (1 - kv). Bearing: Meyerhof
//! general equation with Hansen depth and Meyerhof inclination factors on B' = B - 2e (Das).
//! All results are preliminary and must be checked by a geotechnical engineer.

use serde_json::{json, Map, Value};

use super::engineering::{bearing_capacity_factors, GAMMA_W, PRELIMINARY_NOTE};
use super::util::{
    cell, cell_opt, choice, degrees, need, pmax, pmin, pw, py_hypot, r3, radians, unique, val,
};
use crate::calcbase::{
    axis, chart, float, fmt_g, item, opt, py_round, py_sum, rnd, s, series, table, Calc, CalcError,
    CalcResult, Data, Item,
};

type Point = (f64, f64);

pub const STANDARDS: [(&str, &str); 5] = [
    ("SNI 8460:2017", "Geotechnical design requirements"),
    (
        "Das (2011)",
        "Principles of Foundation Engineering: lateral earth pressure and retaining walls",
    ),
    (
        "Mazindrani & Ganjali (1997)",
        "Lateral earth pressure of c'–φ' soil behind sloping ground",
    ),
    (
        "Mononobe–Okabe; Seed & Whitman (1970)",
        "Seismic active earth pressure and its line of action",
    ),
    (
        "Kramer (1996)",
        "Geotechnical Earthquake Engineering: pseudo-static retaining wall design",
    ),
];

/// Required values (static, seismic); common practice, the user may change them.
const REQ_OVERTURNING: (f64, f64) = (2.0, 1.5);
const REQ_SLIDING: (f64, f64) = (1.5, 1.1);
const REQ_BEARING: (f64, f64) = (3.0, 2.0);
/// e <= B / n
const ECC_DIV: [f64; 2] = [6.0, 4.0];

fn err<T>(message: &str) -> CalcResult<T> {
    Err(CalcError::new(message))
}

/// Python's message for a float divided by zero.
fn div(a: f64, b: f64) -> CalcResult<f64> {
    if b == 0.0 {
        return err("float division by zero");
    }
    Ok(a / b)
}

// --------------------------------------------------------------------------- geometry helpers

/// Area and centroid (shoelace) of a simple polygon; area >= 0.
pub fn poly_area_centroid(points: &[Point]) -> (f64, f64, f64) {
    let (mut a, mut cx, mut cy) = (0.0f64, 0.0f64, 0.0f64);
    let n = points.len();
    for i in 0..n {
        let (x0, y0) = points[i];
        let (x1, y1) = points[(i + 1) % n];
        let cross = x0 * y1 - x1 * y0;
        a += cross;
        cx += (x0 + x1) * cross;
        cy += (y0 + y1) * cross;
    }
    a *= 0.5;
    if a.abs() < 1e-12 {
        return (0.0, 0.0, 0.0);
    }
    (a.abs(), cx / (6.0 * a), cy / (6.0 * a))
}

/// Part of a polygon below (or above) a horizontal line (Sutherland-Hodgman).
pub fn clip_below(points: &[Point], level: f64, keep_below: bool) -> Vec<Point> {
    let inside = |p: Point| {
        if keep_below {
            p.1 <= level
        } else {
            p.1 >= level
        }
    };
    let mut out = Vec::new();
    let n = points.len();
    for i in 0..n {
        let (cur, nxt) = (points[i], points[(i + 1) % n]);
        if inside(cur) {
            out.push(cur);
        }
        if inside(cur) != inside(nxt) {
            let t = (level - cur.1) / (nxt.1 - cur.1);
            out.push((cur.0 + t * (nxt.0 - cur.0), level));
        }
    }
    out
}

// --------------------------------------------------------------------------- earth pressure

/// Rankine active coefficient for a vertical wall and backfill sloping at beta (c' = 0).
pub fn rankine_ka(phi_deg: f64, beta_deg: f64) -> CalcResult<f64> {
    let (phi, beta) = (radians(phi_deg), radians(beta_deg));
    if beta_deg >= phi_deg {
        return err("The backfill slope β must be smaller than φ'");
    }
    let s = pmax(0.0, pw(beta.cos(), 2.0) - pw(phi.cos(), 2.0)).sqrt();
    Ok(beta.cos() * (beta.cos() - s) / (beta.cos() + s))
}

/// Rankine passive coefficient.
pub fn rankine_kp(phi_deg: f64) -> f64 {
    pw(radians(45.0 + phi_deg / 2.0).tan(), 2.0)
}

/// Rankine active coefficient Ka' of a c'-phi' soil behind sloping ground at vertical stress
/// sigma_v (Mazindrani & Ganjali 1997, after Das); may be negative (tension) near the surface.
pub fn mazindrani_ka(phi_deg: f64, beta_deg: f64, c: f64, sigma_v: f64) -> CalcResult<f64> {
    let (phi, beta) = (radians(phi_deg), radians(beta_deg));
    if sigma_v <= 1e-9 {
        if c > 0.0 {
            return Ok(f64::NEG_INFINITY);
        }
        return Ok(rankine_ka(phi_deg, beta_deg)? / beta.cos());
    }
    let r = c / sigma_v;
    let (cb2, cp, sp) = (pw(beta.cos(), 2.0), phi.cos(), phi.sin());
    let root =
        4.0 * cb2 * (cb2 - pw(cp, 2.0)) + 4.0 * r * r * pw(cp, 2.0) + 8.0 * r * cb2 * sp * cp;
    Ok((2.0 * cb2 + 2.0 * r * cp * sp - pmax(0.0, root).sqrt()) / pw(cp, 2.0) - 1.0)
}

/// Coulomb active coefficient (Das): theta = back face from vertical (positive when it leans
/// back under the backfill), alpha = backfill slope, delta = wall friction.
pub fn coulomb_ka(phi_deg: f64, delta_deg: f64, theta_deg: f64, alpha_deg: f64) -> CalcResult<f64> {
    mononobe_okabe_kae(phi_deg, delta_deg, theta_deg, alpha_deg, 0.0, 0.0)
}

/// Mononobe-Okabe seismic active coefficient (Kramer 1996; Das): PAE = 0.5 gamma H^2 (1 - kv) KAE.
pub fn mononobe_okabe_kae(
    phi_deg: f64,
    delta_deg: f64,
    theta_deg: f64,
    alpha_deg: f64,
    kh: f64,
    kv: f64,
) -> CalcResult<f64> {
    let (phi, delta, theta, alpha) = (
        radians(phi_deg),
        radians(delta_deg),
        radians(theta_deg),
        radians(alpha_deg),
    );
    if kv >= 1.0 {
        return err("kv must be smaller than 1");
    }
    let psi = (kh / (1.0 - kv)).atan();
    if phi - alpha - psi < -1e-12 {
        return err("The seismic coefficient is too large for this backfill: φ' − β − atan(kh/(1 − kv)) must not be negative");
    }
    let num = pw((phi - theta - psi).cos(), 2.0);
    let den_a = psi.cos() * pw(theta.cos(), 2.0) * (delta + theta + psi).cos();
    let inner = ((phi + delta).sin() * pmax(0.0, phi - alpha - psi).sin())
        / ((delta + theta + psi).cos() * (alpha - theta).cos());
    Ok(num / (den_a * pw(1.0 + pmax(0.0, inner).sqrt(), 2.0)))
}

// --------------------------------------------------------------------------- bearing of the base

/// Bearing capacity of the base (Das: Meyerhof with depth and inclination factors).
#[derive(Debug, Clone, Copy)]
pub struct BaseBearing {
    pub qu: f64,
    pub nc: f64,
    pub nq: f64,
    pub ngamma: f64,
    pub fcd: f64,
    pub fqd: f64,
    pub fci: f64,
    pub fgi: f64,
    pub q: f64,
}

pub fn base_bearing(
    c: f64,
    phi_deg: f64,
    gamma: f64,
    depth: f64,
    b_eff: f64,
    incl_deg: f64,
) -> CalcResult<BaseBearing> {
    let f = bearing_capacity_factors(phi_deg)?;
    let (nc, nq, ng) = (f.nc, f.nq, f.ngamma);
    let phi = radians(phi_deg);
    let ratio = div(depth, b_eff)?;
    let k = if ratio <= 1.0 { ratio } else { ratio.atan() };
    let fqd = 1.0 + 2.0 * phi.tan() * pw(1.0 - phi.sin(), 2.0) * k;
    let fcd = if phi_deg == 0.0 {
        1.0 + 0.4 * k
    } else {
        fqd - (1.0 - fqd) / (nc * phi.tan())
    };
    let fci = pw(1.0 - incl_deg / 90.0, 2.0);
    let fgi = if phi_deg == 0.0 || incl_deg >= phi_deg {
        0.0
    } else {
        pw(1.0 - incl_deg / phi_deg, 2.0)
    };
    let q = gamma * depth;
    let qu = c * nc * fcd * fci + q * nq * fqd * fci + 0.5 * gamma * b_eff * ng * fgi;
    Ok(BaseBearing {
        qu,
        nc,
        nq,
        ngamma: ng,
        fcd,
        fqd,
        fci,
        fgi,
        q,
    })
}

// --------------------------------------------------------------------------- main analysis

struct Body {
    name: &'static str,
    area: f64,
    w: f64,
    x: f64,
    y: f64,
    kind: &'static str,
    pts: Vec<Point>,
}

#[derive(Debug, Clone, Copy)]
struct Checks {
    fs_ot: f64,
    fs_sl: f64,
    e: f64,
    x_r: f64,
    q_max: f64,
    q_min: f64,
    qu: f64,
    fs_bc: f64,
    incl: f64,
    overturned: bool,
    case: usize,
    sum_h: f64,
    mo: f64,
}

/// Everything about the wall that the checks and the drawing need.
struct Wall {
    b: f64,
    pp: f64,
    phi2: f64,
    c2: f64,
    gamma2: f64,
    d_front: f64,
}

impl Wall {
    fn checks(&self, sum_v: f64, mr: f64, mo: f64, sum_h: f64, case: usize) -> CalcResult<Checks> {
        let (k1, k2) = (2.0 / 3.0, 2.0 / 3.0);
        let b = self.b;
        let fs_ot = if mo > 1e-9 { mr / mo } else { f64::INFINITY };
        let resist = pmax(0.0, sum_v) * radians(k1 * self.phi2).tan() + b * k2 * self.c2 + self.pp;
        let fs_sl = if sum_h > 1e-9 {
            resist / sum_h
        } else {
            f64::INFINITY
        };
        let x_r = if sum_v > 1e-9 {
            (mr - mo) / sum_v
        } else {
            -1.0
        };
        let e = b / 2.0 - x_r;
        let (q_max, q_min, qu, fs_bc, incl, overturned);
        if sum_v <= 0.0 || x_r <= 0.0 || e >= b / 2.0 {
            (q_max, q_min, qu, fs_bc, incl) = (f64::INFINITY, 0.0, 0.0, 0.0, 90.0);
            overturned = true;
        } else {
            overturned = false;
            if e.abs() <= b / 6.0 {
                q_max = sum_v / b * (1.0 + 6.0 * e.abs() / b);
                q_min = sum_v / b * (1.0 - 6.0 * e.abs() / b);
            } else {
                q_max = div(2.0 * sum_v, 3.0 * (b / 2.0 - e.abs()))?;
                q_min = 0.0;
            }
            incl = degrees(sum_h.atan2(sum_v));
            let bear = base_bearing(
                self.c2,
                self.phi2,
                self.gamma2,
                self.d_front,
                b - 2.0 * e.abs(),
                incl,
            )?;
            qu = bear.qu;
            fs_bc = if q_max > 0.0 {
                qu / q_max
            } else {
                f64::INFINITY
            };
        }
        Ok(Checks {
            fs_ot,
            fs_sl,
            e,
            x_r,
            q_max,
            q_min,
            qu,
            fs_bc,
            incl,
            overturned,
            case,
            sum_h,
            mo,
        })
    }
}

/// `eng_wall.analyse`: retaining wall stability (overturning, sliding, eccentricity, bearing),
/// static and, with kh or kv, pseudo-static seismic.
pub fn analyse(inputs: &Data) -> CalcResult<Value> {
    let method = choice(inputs, "method", "rankine");
    if method != "rankine" && method != "coulomb" {
        return err("Choose Rankine or Coulomb");
    }
    let rankine = method == "rankine";
    let wall_type = choice(inputs, "wall_type", "cantilever");
    let n = |key: &str, label: &str, default: Option<f64>, lo: f64, hi: f64| {
        need(inputs, key, label, default, Some(lo), Some(hi))
    };
    let h = n("H", "Wall height H", None, 0.5, 30.0)?;
    let toe = n("toe", "Toe length", Some(0.0), 0.0, 20.0)?;
    let heel = n("heel", "Heel length", Some(0.0), 0.0, 30.0)?;
    let t_top = n("t_top", "Stem thickness at the top", None, 0.1, 10.0)?;
    let t_bot = n("t_bot", "Stem thickness at the base", None, 0.1, 20.0)?;
    let batter = n("back_batter", "Back face batter", Some(0.0), 0.0, 20.0)?;
    let d = n("D_base", "Base thickness", None, 0.1, 5.0)?;
    let gc = n("gamma_c", "Concrete unit weight", Some(24.0), 15.0, 30.0)?;
    let gamma = n("gamma", "Backfill unit weight γ", None, 10.0, 25.0)?;
    let gamma_sat = n(
        "gamma_sat",
        "Backfill saturated unit weight γsat",
        Some(gamma + 1.0),
        GAMMA_W + 0.1,
        26.0,
    )?;
    let phi = n("phi", "Backfill friction angle φ'", None, 10.0, 50.0)?;
    let c = n("c", "Backfill cohesion c'", Some(0.0), 0.0, 200.0)?;
    let beta = n("beta", "Backfill slope β", Some(0.0), 0.0, 45.0)?;
    let delta = n(
        "delta",
        "Wall friction δ",
        Some(py_round(2.0 * phi / 3.0, 2)),
        0.0,
        phi,
    )?;
    let q = n("q", "Surcharge q", Some(0.0), 0.0, 500.0)?;
    let gw = val(
        inputs,
        "gw",
        "Groundwater depth behind the wall",
        None,
        Some(0.0),
        None,
        false,
    )?;
    let phi2 = n("found_phi", "Foundation friction angle φ'", None, 0.0, 50.0)?;
    let c2 = n("found_c", "Foundation cohesion c'", Some(0.0), 0.0, 500.0)?;
    let gamma2 = n("found_gamma", "Foundation unit weight γ", None, 10.0, 25.0)?;
    let d_front = n(
        "D_front",
        "Depth of the base below the ground in front",
        Some(d),
        0.0,
        10.0,
    )?;
    let q_allow = val(
        inputs,
        "q_allow",
        "Allowable bearing pressure",
        None,
        Some(1.0),
        None,
        false,
    )?;
    let passive = choice(inputs, "passive", "no") == "yes";
    let kh = n("kh", "Seismic coefficient kh", Some(0.0), 0.0, 0.6)?;
    let kv = n(
        "kv",
        "Vertical seismic coefficient kv",
        Some(0.0),
        -0.3,
        0.3,
    )?;
    let req_ot = (
        n(
            "fs_ot",
            "Required FS overturning",
            Some(REQ_OVERTURNING.0),
            1.0,
            5.0,
        )?,
        n(
            "fs_ot_eq",
            "Required FS overturning, seismic",
            Some(REQ_OVERTURNING.1),
            1.0,
            5.0,
        )?,
    );
    let req_sl = (
        n(
            "fs_sl",
            "Required FS sliding",
            Some(REQ_SLIDING.0),
            1.0,
            5.0,
        )?,
        n(
            "fs_sl_eq",
            "Required FS sliding, seismic",
            Some(REQ_SLIDING.1),
            1.0,
            5.0,
        )?,
    );
    let req_bc = (
        n(
            "fs_bc",
            "Required FS bearing",
            Some(REQ_BEARING.0),
            1.0,
            6.0,
        )?,
        n(
            "fs_bc_eq",
            "Required FS bearing, seismic",
            Some(REQ_BEARING.1),
            1.0,
            6.0,
        )?,
    );
    let pick = |pair: (f64, f64), case: usize| if case == 0 { pair.0 } else { pair.1 };

    if t_bot < t_top - 1e-9 {
        return err("The stem must not be thinner at the base than at the top");
    }
    if t_top + batter > t_bot + 1e-9 {
        return err("Stem top thickness plus back batter cannot exceed the stem base thickness");
    }
    if h <= d + 0.2 {
        return err("Wall height H must exceed the base thickness");
    }
    if beta >= phi {
        return err("The backfill slope β must be smaller than φ'");
    }
    if c2 == 0.0 && phi2 == 0.0 {
        return err("Enter the strength of the foundation soil (φ' or c')");
    }

    let mut notes: Vec<String> = Vec::new();
    let b = toe + t_bot + heel;
    let tb = radians(beta).tan();
    let x_back0 = toe + t_bot; // stem back face at the base top
    let x_bt = x_back0 - batter; // stem back face at the top
    let x_ft = x_bt - t_top; // stem front face at the top
    let mut y_w = gw.map(|g| h - g); // water level above the base underside
    if y_w.is_some_and(|y| y <= 0.0) {
        y_w = None;
        notes.push("Groundwater is below the base; no water pressure or uplift.".into());
    }
    let surface = |x: f64| h + pmax(0.0, x - x_bt) * tb;

    // Bodies that move with the wall: concrete and the soil between the stem and the plane.
    let mut bodies: Vec<Body> = Vec::new();
    let mut add = |name: &'static str,
                   pts: Vec<Point>,
                   unit: f64,
                   unit_wet: Option<f64>,
                   kind: &'static str| {
        let parts: Vec<(Vec<Point>, f64)> = match (unit_wet, y_w) {
            (Some(wet), Some(yw)) => vec![
                (clip_below(&pts, yw, false), unit),
                (clip_below(&pts, yw, true), wet),
            ],
            _ => vec![(pts.clone(), unit)],
        };
        let (mut area, mut w, mut mx, mut my) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for (poly, uw) in &parts {
            if poly.len() < 3 {
                continue;
            }
            let (a, cx, cy) = poly_area_centroid(poly);
            area += a;
            w += a * uw;
            mx += a * uw * cx;
            my += a * uw * cy;
        }
        if w > 1e-9 {
            bodies.push(Body {
                name,
                area,
                w,
                x: mx / w,
                y: my / w,
                kind,
                pts,
            });
        }
    };

    add(
        "Stem",
        vec![(toe, d), (x_back0, d), (x_bt, h), (x_ft, h)],
        gc,
        None,
        "concrete",
    );
    add(
        "Base",
        vec![(0.0, 0.0), (b, 0.0), (b, d), (0.0, d)],
        gc,
        None,
        "concrete",
    );
    let (hp, theta, plane): (f64, f64, Vec<Point>);
    if rankine {
        let plane_top = surface(b);
        hp = plane_top;
        theta = 0.0;
        add(
            "Soil above the heel",
            vec![(x_back0, d), (b, d), (b, h), (x_bt, h)],
            gamma,
            Some(gamma_sat),
            "soil",
        );
        if beta > 0.0 && b > x_bt {
            add(
                "Sloping backfill above the wall top",
                vec![(x_bt, h), (b, h), (b, plane_top)],
                gamma,
                Some(gamma_sat),
                "soil",
            );
        }
        plane = vec![(b, 0.0), (b, plane_top)];
    } else {
        hp = h;
        theta = degrees((b - x_bt).atan2(h));
        let x_at_d = b - (b - x_bt) * d / h;
        if x_at_d > x_back0 + 1e-6 {
            add(
                "Soil between the stem and the pressure plane",
                vec![(x_back0, d), (x_at_d, d), (x_bt, h)],
                gamma,
                Some(gamma_sat),
                "soil",
            );
        }
        plane = vec![(b, 0.0), (x_bt, h)];
        if c > 0.0 {
            notes.push("Coulomb: the backfill cohesion c' is ignored (conservative).".into());
        }
        if theta > 0.5 {
            notes.push("Coulomb: thrust on the plane from the heel corner to the top of the stem back; the soil inside it moves with the wall.".into());
        }
    }

    // Active pressure along the plane (depth z below the plane top, vertical).
    let zw = y_w.map(|y| hp - y);
    let gamma_sub = gamma_sat - GAMMA_W;
    let sigma_v = |z: f64| match zw {
        Some(zw) if z > zw => q + gamma * zw + gamma_sub * (z - zw),
        _ => q + gamma * z,
    };
    let k_static_c0 = if rankine {
        rankine_ka(phi, beta)?
    } else {
        coulomb_ka(phi, delta, theta, beta)?
    };
    let cos_beta = radians(beta).cos();
    let sigma_a = |z: f64| -> CalcResult<f64> {
        let sv = sigma_v(z);
        if rankine && c > 0.0 {
            return Ok(pmax(0.0, sv * mazindrani_ka(phi, beta, c, sv)? * cos_beta));
        }
        Ok(sv * k_static_c0)
    };

    let n_steps = 400usize;
    let dz = hp / n_steps as f64;
    let zs: Vec<f64> = (0..=n_steps).map(|i| i as f64 * dz).collect();
    let sig: Vec<f64> = zs.iter().map(|&z| sigma_a(z)).collect::<CalcResult<_>>()?;
    let pa = py_sum(
        &(0..n_steps)
            .map(|i| (sig[i] + sig[i + 1]) / 2.0 * dz)
            .collect::<Vec<_>>(),
    );
    let ma = py_sum(
        &(0..n_steps)
            .map(|i| (sig[i] + sig[i + 1]) / 2.0 * dz * (hp - (zs[i] + zs[i + 1]) / 2.0))
            .collect::<Vec<_>>(),
    );
    let ya = if pa > 1e-9 { ma / pa } else { hp / 3.0 };
    let crack = if c > 0.0 && rankine {
        let crack = zs
            .iter()
            .zip(&sig)
            .find(|(_, s)| **s > 1e-6)
            .map_or(hp, |(z, _)| *z);
        if crack > 1e-6 {
            notes.push("Tension zone at the top of the backfill: active pressure set to zero there (no tension).".into());
        }
        crack
    } else {
        0.0
    };
    let eps = radians(if rankine { beta } else { theta + delta });
    let plane_x = |y: f64| if rankine { b } else { b - (b - x_bt) * y / h };
    let (ph, pv) = (pa * eps.cos(), pa * eps.sin());
    let xa = plane_x(ya);

    // Water on the plane and uplift under the base (no water in front of the wall).
    let (mut uw, mut uwv, mut yu, mut u) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    if let Some(zw) = zw.filter(|zw| *zw < hp) {
        let hw = hp - zw;
        uw = 0.5 * GAMMA_W * hw * hw;
        yu = hw / 3.0;
        uwv = if rankine {
            0.0
        } else {
            uw * radians(theta).tan()
        };
        u = 0.5 * GAMMA_W * pmin(hw, hp) * b;
        notes.push("Groundwater behind the wall: water thrust on the plane and triangular uplift under the base (no water in front) are included.".into());
    }

    // Static forces and moments about the toe.
    let wt = py_sum(&bodies.iter().map(|bd| bd.w).collect::<Vec<_>>());
    let mr_w = py_sum(&bodies.iter().map(|bd| bd.w * bd.x).collect::<Vec<_>>());
    let sum_v = wt + pv + uwv - u;
    let mr = mr_w + pv * xa + uwv * plane_x(yu);
    let mo = ph * ya + uw * yu + u * 2.0 * b / 3.0;
    let sum_h = ph + uw;

    let kp = rankine_kp(phi2);
    let pp = if passive {
        0.5 * kp * gamma2 * pw(d_front, 2.0) + 2.0 * c2 * kp.sqrt() * d_front
    } else {
        0.0
    };
    let wall = Wall {
        b,
        pp,
        phi2,
        c2,
        gamma2,
        d_front,
    };
    let stat = wall.checks(sum_v, mr, mo, sum_h, 0)?;

    let mut seismic: Option<Checks> = None;
    let (mut kae, mut d_pae, mut d_pae_h) = (0.0f64, 0.0f64, 0.0f64);
    let (mut inertia_h, mut inertia_m) = (0.0f64, 0.0f64);
    if kh > 0.0 || kv != 0.0 {
        kae = mononobe_okabe_kae(phi, if rankine { beta } else { delta }, theta, beta, kh, kv)?;
        let soil_part = py_sum(
            &(0..n_steps)
                .map(|i| (sigma_v(zs[i]) - q + sigma_v(zs[i + 1]) - q) / 2.0 * dz)
                .collect::<Vec<_>>(),
        );
        d_pae = pmax(0.0, ((1.0 - kv) * kae - k_static_c0) * (soil_part + q * hp));
        d_pae_h = d_pae * eps.cos();
        let d_pae_v = d_pae * eps.sin();
        let y_d = 0.6 * hp;
        let x_d = plane_x(y_d);
        inertia_h = py_sum(&bodies.iter().map(|bd| kh * bd.w).collect::<Vec<_>>());
        inertia_m = py_sum(&bodies.iter().map(|bd| kh * bd.w * bd.y).collect::<Vec<_>>());
        let sum_v_e = wt * (1.0 - kv) + pv + d_pae_v + uwv - u;
        let mr_e = mr_w * (1.0 - kv) + pv * xa + d_pae_v * x_d + uwv * plane_x(yu);
        let mo_e = mo + d_pae_h * y_d + inertia_m;
        let sum_h_e = sum_h + d_pae_h + inertia_h;
        seismic = Some(wall.checks(sum_v_e, mr_e, mo_e, sum_h_e, 1)?);
        if c > 0.0 {
            notes.push(
                "Seismic increment from Mononobe–Okabe without cohesion (conservative).".into(),
            );
        }
        if zw.is_some() {
            notes.push("Seismic increment uses the average effective unit weight; hydrodynamic water pressure is not included.".into());
        }
    }

    // Checks with required values.
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut flags: Vec<Value> = Vec::new();
    let mut add_check = |name: &str,
                         case: usize,
                         value: f64,
                         required: f64,
                         ok: bool,
                         unit: &str,
                         req_text: Option<String>| {
        let label_case = if case == 1 { "Seismic" } else { "Static" };
        let shown = if value.is_finite() {
            rnd(Some(value), 3)
        } else {
            None
        };
        let req_text = req_text.unwrap_or_else(|| format!("≥ {}", fmt_g(required)));
        rows.push(vec![
            s(name),
            s(label_case),
            shown.map_or_else(|| s("∞"), float),
            s(req_text.clone()),
            s(if ok { "OK" } else { "Not OK" }),
        ]);
        flags.push(
            json!({"check": name, "case": label_case, "value": opt(shown), "unit": unit,
                          "required": req_text, "ok": ok}),
        );
    };
    for res in std::iter::once(stat).chain(seismic) {
        let i = res.case;
        add_check(
            "Overturning FS",
            i,
            res.fs_ot,
            pick(req_ot, i),
            res.fs_ot >= pick(req_ot, i),
            "",
            None,
        );
        add_check(
            "Sliding FS",
            i,
            res.fs_sl,
            pick(req_sl, i),
            res.fs_sl >= pick(req_sl, i),
            "",
            None,
        );
        let dv = ECC_DIV[i];
        let lim = b / dv;
        add_check(
            "Eccentricity e (m)",
            i,
            if res.overturned {
                f64::INFINITY
            } else {
                res.e.abs()
            },
            lim,
            !res.overturned && res.e.abs() <= lim + 1e-9,
            "m",
            Some(format!(
                "≤ B/{} = {}",
                fmt_g(dv),
                fmt_g(rnd(Some(lim), 3).unwrap_or(f64::NAN))
            )),
        );
        if !res.overturned {
            add_check(
                "Bearing FS = qu / q_max",
                i,
                res.fs_bc,
                pick(req_bc, i),
                res.fs_bc >= pick(req_bc, i),
                "",
                None,
            );
            if let Some(qa) = q_allow {
                add_check(
                    "q_max (kPa)",
                    i,
                    res.q_max,
                    qa,
                    res.q_max <= qa + 1e-9,
                    "kPa",
                    Some(format!("≤ q_allow = {}", fmt_g(qa))),
                );
            }
        } else {
            add_check(
                "Bearing FS = qu / q_max",
                i,
                0.0,
                pick(req_bc, i),
                false,
                "",
                None,
            );
        }
    }
    let all_ok = flags.iter().all(|f| f["ok"] == Value::Bool(true));
    if stat.overturned {
        notes.insert(0, "The resultant falls outside the base: the wall overturns. Widen the base or lengthen the heel.".into());
    } else if stat.e.abs() > b / 6.0 {
        notes.push("e > B/6: part of the base lifts off; q_max = 2ΣV / (3(B/2 − e)).".into());
    }

    // Tables.
    let mut weight_rows: Vec<Vec<Value>> = bodies
        .iter()
        .map(|bd| {
            vec![
                s(bd.name),
                cell(bd.area),
                cell(bd.w),
                cell(bd.x),
                cell(bd.w * bd.x),
            ]
        })
        .collect();
    weight_rows.push(vec![
        s("Earth thrust, vertical component Pv"),
        Value::Null,
        cell(pv),
        cell(xa),
        cell(pv * xa),
    ]);
    if uwv != 0.0 {
        weight_rows.push(vec![
            s("Water thrust, vertical component"),
            Value::Null,
            cell(uwv),
            cell(plane_x(yu)),
            cell(uwv * plane_x(yu)),
        ]);
    }
    if u != 0.0 {
        weight_rows.push(vec![
            s("Uplift under the base"),
            Value::Null,
            cell(-u),
            cell(2.0 * b / 3.0),
            Value::Null,
        ]);
    }
    weight_rows.push(vec![
        s("Total"),
        Value::Null,
        cell(sum_v),
        Value::Null,
        cell(mr),
    ]);
    let mut force_rows: Vec<Vec<Value>> = vec![vec![
        s("Earth thrust, horizontal component Ph"),
        cell(ph),
        cell(ya),
        cell(ph * ya),
    ]];
    if uw != 0.0 {
        force_rows.push(vec![
            s("Water thrust on the plane"),
            cell(uw),
            cell(yu),
            cell(uw * yu),
        ]);
    }
    if u != 0.0 {
        force_rows.push(vec![
            s("Uplift under the base"),
            Value::Null,
            Value::Null,
            cell(u * 2.0 * b / 3.0),
        ]);
    }
    force_rows.push(vec![s("Total, static"), cell(sum_h), Value::Null, cell(mo)]);
    if let Some(se) = &seismic {
        force_rows.push(vec![
            s("Seismic increment ΔPAE, horizontal"),
            cell(d_pae_h),
            cell(0.6 * hp),
            cell(d_pae_h * 0.6 * hp),
        ]);
        force_rows.push(vec![
            s("Inertia of the wall and soil on it, kh·W"),
            cell(inertia_h),
            cell_opt((inertia_h != 0.0).then(|| inertia_m / inertia_h)),
            cell(inertia_m),
        ]);
        force_rows.push(vec![
            s("Total, seismic"),
            cell(se.sum_h),
            Value::Null,
            cell(se.mo),
        ]);
    }
    let tables = vec![
        table(
            "Vertical forces and resisting moments about the toe",
            &[
                "Item",
                "Area (m²/m)",
                "Force (kN/m)",
                "Arm from toe (m)",
                "Moment (kN·m/m)",
            ],
            weight_rows,
            Some(&["Item", "Force (kN/m)", "Moment (kN·m/m)"]),
            None,
        ),
        table(
            "Horizontal forces and overturning moments about the toe",
            &[
                "Item",
                "Force (kN/m)",
                "Height above base (m)",
                "Moment (kN·m/m)",
            ],
            force_rows,
            Some(&["Item", "Force (kN/m)", "Moment (kN·m/m)"]),
            None,
        ),
    ];

    // Charts: horizontal pressure with depth.
    let hp_scale = eps.cos();
    let mut pts_soil: Vec<(Option<f64>, Option<f64>)> = zs
        .iter()
        .zip(&sig)
        .step_by(10)
        .map(|(z, sg)| (Some(sg * hp_scale), Some(*z)))
        .collect();
    pts_soil.push((Some(sig[n_steps] * hp_scale), Some(hp)));
    let mut chart_series = vec![series(
        "Active earth pressure, horizontal",
        &pts_soil,
        "line",
        false,
    )];
    if let Some(zw) = zw.filter(|zw| *zw < hp) {
        chart_series.push(series(
            "Water pressure",
            &[(Some(0.0), Some(zw)), (Some(GAMMA_W * (hp - zw)), Some(hp))],
            "line",
            true,
        ));
    }
    if seismic.is_some() && d_pae > 0.0 {
        // Seed & Whitman increment as an inverted triangle (resultant at 0.6 H).
        let top = 2.0 * d_pae_h / hp * 1.0;
        let pts: Vec<(Option<f64>, Option<f64>)> = zs
            .iter()
            .step_by(20)
            .zip(sig.iter().step_by(20))
            .map(|(z, sg)| (Some(top * (1.0 - z / hp) + sg * hp_scale), Some(*z)))
            .collect();
        chart_series.push(series(
            "Seismic increment (inverted triangle)",
            &pts,
            "line",
            true,
        ));
    }
    let charts = vec![chart(
        "Lateral pressure on the pressure plane",
        axis("Horizontal pressure (kPa)", false, false),
        axis("Depth below the top of the plane (m)", false, true),
        chart_series,
    )];

    // Section drawing (equal scale; drawn by the interface).
    let section = section(&SectionIn {
        bodies: &bodies,
        b,
        d,
        h,
        x_bt,
        beta,
        d_front,
        plane: &plane,
        zs: &zs,
        sig: &sig,
        hp_scale,
        y_w,
        res: &stat,
        ph,
        pv,
        xa,
        ya,
        wt,
        method: &method,
    });

    // Values.
    let r4 = |x: f64| rnd(Some(x), 4);
    let r3v = |x: f64| rnd(Some(x), 3);
    let fin = |x: f64, digits: i32| {
        if x.is_finite() {
            rnd(Some(x), digits)
        } else {
            None
        }
    };
    let mut values: Vec<(&str, Option<f64>, &str)> = vec![
        ("Base width B", r4(b), "m"),
        ("Height of the pressure plane", r4(hp), "m"),
        (
            if rankine {
                "Ka (c' = 0)"
            } else {
                "Ka (Coulomb)"
            },
            r4(k_static_c0),
            "",
        ),
        ("Kp (foundation soil)", r4(kp), ""),
        ("Active thrust Pa", r4(pa), "kN/m"),
        ("Ph", r4(ph), "kN/m"),
        ("Pv", r4(pv), "kN/m"),
        ("Pa acts above the base underside at", r4(ya), "m"),
        (
            "Passive resistance Pp",
            if passive { r4(pp) } else { None },
            "kN/m",
        ),
        ("ΣV", r4(sum_v), "kN/m"),
        ("ΣM resisting", r4(mr), "kN·m/m"),
        ("ΣM overturning", r4(mo), "kN·m/m"),
        ("Eccentricity e", r3v(stat.e), "m"),
        ("B/6", r3v(b / 6.0), "m"),
        ("q_max (toe)", fin(stat.q_max, 4), "kPa"),
        ("q_min (heel)", r4(stat.q_min), "kPa"),
        ("Load inclination ψ", r3v(stat.incl), "°"),
        ("Ultimate bearing capacity qu", r4(stat.qu), "kPa"),
    ];
    if !rankine {
        values.insert(2, ("Plane inclination from vertical θ", r3v(theta), "°"));
        values.insert(3, ("Wall friction δ", r3v(delta), "°"));
    }
    if crack > 1e-6 {
        values.push(("Depth of the tension zone", r3v(crack), "m"));
    }
    if let Some(se) = &seismic {
        values.extend([
            ("K_AE (Mononobe–Okabe)", r4(kae), ""),
            ("ΔPAE", r4(d_pae), "kN/m"),
            ("Overturning FS, seismic", r3v(se.fs_ot), ""),
            ("Sliding FS, seismic", r3v(se.fs_sl), ""),
            ("Eccentricity e, seismic", r3v(se.e), "m"),
            ("q_max, seismic", fin(se.q_max, 4), "kPa"),
        ]);
    }
    let mut summary: Vec<Item> = vec![
        item("FS overturning", opt(r3v(stat.fs_ot)), ""),
        item("FS sliding", opt(r3v(stat.fs_sl)), ""),
        item("e", opt(r3v(stat.e)), "m"),
        item("q_max", opt(fin(stat.q_max, 4)), "kPa"),
        item("FS bearing", opt(r3v(stat.fs_bc)), ""),
    ];
    if let Some(se) = &seismic {
        summary.push(item("FS overturning, seismic", opt(r3v(se.fs_ot)), ""));
        summary.push(item("FS sliding, seismic", opt(r3v(se.fs_sl)), ""));
    }

    notes.extend([
        "Sliding resistance: ΣV·tan(2/3·φ'₂) + B·(2/3)·c'₂ (+ Pp when passive resistance is counted), after Das.".to_string(),
        if passive {
            "Passive resistance in front of the toe is counted.".to_string()
        } else {
            "Passive resistance in front of the toe is not counted (conservative).".to_string()
        },
        "Soil above the toe is ignored (conservative).".into(),
        "Bearing: Meyerhof equation with Hansen depth factors and Meyerhof inclination factors on B' = B − 2e (Das).".into(),
        "Required values: overturning ≥ 2.0, sliding ≥ 1.5, bearing ≥ 3.0, e ≤ B/6 static; ≥ 1.5, ≥ 1.1, ≥ 2.0 and e ≤ B/4 seismic, as common practice with SNI 8460:2017. Change them to the project specification where it differs.".into(),
        "Stem and base structural design (bending, shear, reinforcement) is not part of this check.".into(),
        "Overall stability (a slip surface below the wall) must be checked separately with the slope stability analysis.".into(),
        PRELIMINARY_NOTE.into(),
    ]);
    if wall_type == "gravity" && rankine && heel < 0.05 {
        notes.push(
            "Gravity wall without a heel: Coulomb with wall friction is usually more appropriate."
                .into(),
        );
    }
    let method_text = format!(
        "{}{}; overturning, sliding and bearing after Das",
        if rankine {
            "Rankine earth pressure on the vertical plane through the heel"
        } else {
            "Coulomb earth pressure with wall friction"
        },
        if seismic.is_some() {
            "; Mononobe–Okabe seismic increment (Seed & Whitman)"
        } else {
            ""
        }
    );
    let calc = Calc {
        summary,
        values: values
            .into_iter()
            .filter_map(|(label, v, unit)| v.map(|v| item(label, float(v), unit)))
            .collect(),
        tables,
        charts,
        notes: unique(&notes),
        method: method_text,
        lab: None,
    };
    let mut out = match calc.to_value() {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    out.insert("section".into(), section);
    out.insert("checks".into(), Value::Array(flags));
    out.insert("standards".into(), standards(&STANDARDS));
    out.insert("status".into(), s(if all_ok { "pass" } else { "fail" }));
    let summary_text = format!(
        "{}{}",
        out.get("summary").and_then(Value::as_str).unwrap_or(""),
        if all_ok {
            "; Checks = all OK"
        } else {
            "; Checks = not OK"
        }
    );
    out.insert("summary".into(), s(summary_text));
    Ok(Value::Object(out))
}

/// `[list(s) for s in STANDARDS]`.
pub(super) fn standards(list: &[(&str, &str)]) -> Value {
    Value::Array(list.iter().map(|(a, b)| json!([a, b])).collect())
}

fn pt(x: f64, y: f64) -> Value {
    json!([float(r3(x)), float(r3(y))])
}

struct SectionIn<'a> {
    bodies: &'a [Body],
    b: f64,
    d: f64,
    h: f64,
    x_bt: f64,
    beta: f64,
    d_front: f64,
    plane: &'a [Point],
    zs: &'a [f64],
    sig: &'a [f64],
    hp_scale: f64,
    y_w: Option<f64>,
    res: &'a Checks,
    ph: f64,
    pv: f64,
    xa: f64,
    ya: f64,
    wt: f64,
    method: &'a str,
}

fn section(a: &SectionIn<'_>) -> Value {
    let (b, d, h) = (a.b, a.d, a.h);
    let tb = radians(a.beta).tan();
    let far = b + pmax(1.0, 0.6 * h);
    let mut polys: Vec<Value> = a
        .bodies
        .iter()
        .map(|bd| {
            json!({"role": bd.kind, "points": bd.pts.iter().map(|p| pt(p.0, p.1)).collect::<Vec<_>>()})
        })
        .collect();
    let mut lines: Vec<Value> = vec![
        json!({"role": "ground", "points": [pt(a.x_bt, h), pt(far, h + (far - a.x_bt) * tb)]}),
        json!({"role": "ground", "points": [
            [float(r3(-pmax(1.0, 0.4 * h))), float(r3(a.d_front))],
            [float(0.0), float(r3(a.d_front))],
        ]}),
        json!({"role": "plane", "points": a.plane.iter().map(|p| pt(p.0, p.1)).collect::<Vec<_>>()}),
    ];
    if let Some(yw) = a.y_w {
        lines.push(json!({"role": "water", "points": [pt(a.x_bt, yw), pt(far, yw)]}));
    }
    // Pressure diagram drawn behind the plane, horizontal component.
    let smax = match a.sig.split_first() {
        Some((first, rest)) => {
            rest.iter().fold(*first, |m, v| if *v > m { *v } else { m }) * a.hp_scale
        }
        None => 0.0,
    };
    let scale = if smax > 0.0 {
        0.35 * pmax(b, h) / smax
    } else {
        0.0
    };
    if scale > 0.0 {
        let top_y = a.plane[1].1;
        let bottom_x = a.plane[0].0;
        let top_x = a.plane[1].0;
        let px =
            |y: f64| bottom_x + (top_x - bottom_x) * if top_y != 0.0 { y / top_y } else { 0.0 };
        let mut pts: Vec<Value> =
            a.zs.iter()
                .zip(a.sig)
                .step_by(20)
                .map(|(z, sg)| pt(px(top_y - z) + sg * a.hp_scale * scale, top_y - z))
                .collect();
        let last = a.sig[a.sig.len() - 1];
        pts.push(json!([
            float(r3(px(0.0) + last * a.hp_scale * scale)),
            float(0.0)
        ]));
        let mut poly = vec![pt(top_x, top_y)];
        poly.extend(pts);
        poly.push(json!([float(r3(bottom_x)), float(0.0)]));
        polys.push(json!({"role": "pressure", "points": poly}));
    }
    let mut arrows: Vec<Value> = Vec::new();
    let span = pmax(b, h);
    if a.ph > 0.0 {
        let dx = 0.25 * span;
        let ang = a.pv.atan2(a.ph);
        arrows.push(json!({"role": "force", "label": "Pa", "value": opt(rnd(Some(py_hypot(a.ph, a.pv)), 4)), "unit": "kN/m",
                           "from": pt(a.xa + dx, a.ya + dx * ang.tan()), "to": pt(a.xa, a.ya)}));
    }
    if a.wt > 0.0 {
        let wx = py_sum(&a.bodies.iter().map(|bd| bd.w * bd.x).collect::<Vec<_>>()) / a.wt;
        arrows.push(
            json!({"role": "weight", "label": "W", "value": opt(rnd(Some(a.wt), 4)), "unit": "kN/m",
                           "from": pt(wx, d + 0.45 * (h - d)), "to": pt(wx, d + 0.15 * (h - d))}),
        );
    }
    let mut marks: Vec<Value> = vec![
        json!({"role": "third", "at": [float(r3(b / 3.0)), float(0.0)]}),
        json!({"role": "third", "at": [float(r3(2.0 * b / 3.0)), float(0.0)]}),
    ];
    let res = a.res;
    if !res.overturned && res.q_max.is_finite() && res.q_max > 0.0 {
        let qs = 0.25 * span / res.q_max;
        let e = res.e;
        let (q_toe, q_heel) = if e >= 0.0 {
            (res.q_max, res.q_min)
        } else {
            (res.q_min, res.q_max)
        };
        let zero = float(0.0);
        let pts_b: Vec<Value> = if e.abs() <= b / 6.0 {
            vec![
                json!([zero, zero]),
                json!([zero, float(r3(-q_toe * qs))]),
                pt(b, -q_heel * qs),
                json!([float(r3(b)), zero]),
            ]
        } else {
            let length = 3.0 * (b / 2.0 - e.abs());
            if e >= 0.0 {
                vec![
                    json!([zero, zero]),
                    json!([zero, float(r3(-q_toe * qs))]),
                    json!([float(r3(length)), zero]),
                ]
            } else {
                vec![
                    json!([float(r3(b - length)), zero]),
                    pt(b, -q_heel * qs),
                    json!([float(r3(b)), zero]),
                ]
            }
        };
        polys.push(json!({"role": "bearing", "points": pts_b}));
        marks.push(json!({"role": "resultant", "at": [float(r3(res.x_r)), float(0.0)]}));
    }
    let labels = vec![
        json!({"at": [float(r3(b / 2.0)), float(r3(-0.02 * span))], "text": format!("B = {:.2} m", b)}),
    ];
    json!({"polygons": polys, "lines": lines, "arrows": arrows, "marks": marks, "labels": labels,
           "pressure_max": opt(rnd(Some(smax), 4)), "method": a.method})
}

#[cfg(test)]
#[path = "wall_tests.rs"]
mod tests;
