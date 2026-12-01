//! CPT / CPTu interpretation: corrected cone resistance, friction ratio, pore pressure ratio,
//! soil behaviour type index (Robertson 2009) and dissipation t50 / ch (Teh & Houlsby 1991)
//! (port of `backend/app/cpt_calc.py`).

use serde_json::{Map, Value};

use super::py;
use crate::calcbase::{
    axis, chart, int, item, num, opt, py_sum, rnd, s, series, table, thin, Calc, CalcError, CalcFn,
    CalcResult, Data, Item,
};

/// kPa, atmospheric pressure.
pub const PA: f64 = 101.325;
pub const GAMMA_W: f64 = 9.81;
/// kPa per kg/cm².
pub const KGCM2: f64 = 98.0665;

/// Upper Ic limit, zone number, description.
pub const ZONES: [(f64, i64, &str); 6] = [
    (1.31, 7, "Gravelly sand to dense sand"),
    (2.05, 6, "Sands: clean sand to silty sand"),
    (2.60, 5, "Sand mixtures: silty sand to sandy silt"),
    (2.95, 4, "Silt mixtures: clayey silt to silty clay"),
    (3.60, 3, "Clays: silty clay to clay"),
    (99.0, 2, "Organic soils: clay"),
];

/// The worksheet calculations of this module, by their Python names.
pub fn registry() -> Vec<(&'static str, CalcFn)> {
    vec![("cpt_calc.interpret", interpret)]
}

/// Soil behaviour type zone `(number, name)` of an Ic value.
pub fn zone_of(ic: f64) -> (i64, &'static str) {
    for (limit, number, name) in ZONES {
        if ic < limit {
            return (number, name);
        }
    }
    (2, ZONES[5].2)
}

/// Normalised values of one reading (Robertson 2009, iterated stress exponent n).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Normalised {
    pub qtn: Option<f64>,
    pub fr: Option<f64>,
    pub ic: Option<f64>,
    pub n: Option<f64>,
}

/// Qtn, Fr, Ic and n from qt, fs, σv0 and σ'v0 (kPa).
pub fn normalised(qt: f64, fs: f64, sv: f64, sv_eff: f64) -> CalcResult<Normalised> {
    let net = qt - sv;
    if net <= 0.0 || sv_eff <= 0.0 {
        return Ok(Normalised::default());
    }
    let fr = if fs > 0.0 {
        Some(fs / net * 100.0)
    } else {
        None
    };
    let Some(fr) = fr.filter(|f| *f > 0.0) else {
        return Ok(Normalised::default());
    };
    let mut n = 1.0;
    let mut ic: Option<f64> = None;
    let mut qtn = 0.0;
    for _ in 0..30 {
        qtn = (net / PA) * py::pow(PA / sv_eff, n)?;
        if qtn <= 0.0 {
            return Ok(Normalised {
                qtn: None,
                fr: Some(fr),
                ic: None,
                n: None,
            });
        }
        let ic_new =
            py::sqrt(py::pow(3.47 - py::log10(qtn)?, 2.0)? + py::pow(py::log10(fr)? + 1.22, 2.0)?)?;
        let n_new = py::min2(
            1.0,
            py::max2(0.0, 0.381 * ic_new + 0.05 * (sv_eff / PA) - 0.15),
        );
        if let Some(prev) = ic {
            if (ic_new - prev).abs() < 1e-4 && (n_new - n).abs() < 1e-4 {
                ic = Some(ic_new);
                break;
            }
        }
        ic = Some(ic_new);
        n = n_new;
    }
    Ok(Normalised {
        qtn: Some(qtn),
        fr: Some(fr),
        ic,
        n: Some(n),
    })
}

struct Point {
    z: f64,
    qt: f64,
    bq: Option<f64>,
    ic: Option<f64>,
}

/// CPT / CPTu interpretation of a CPT record (`readings` with depth, qc, fs, u2; `qc_unit`,
/// `area_ratio`, `unit_weight`, `nkt`, `gw_depth`; optional `dissipation` readings).
pub fn interpret(record: &Data) -> CalcResult<Value> {
    let mut readings: Vec<&Map<String, Value>> = py::get_rows(record.get("readings"))?
        .into_iter()
        .filter(|r| num(r.get("depth")).is_some() && num(r.get("qc")).is_some())
        .collect();
    let mut keyed = Vec::with_capacity(readings.len());
    for r in &readings {
        keyed.push((py::float_at(r, "depth")?, *r));
    }
    keyed.sort_by(|a, b| py::cmp_f64(a.0, b.0));
    readings = keyed.iter().map(|(_, r)| *r).collect();
    if readings.len() < 2 {
        return Err(CalcError::new("Enter at least two readings"));
    }
    let units = record
        .get("qc_unit")
        .filter(|v| py::truthy(Some(v)))
        .map_or_else(|| "kgcm2".to_string(), py::py_str);
    let unit = if units == "mpa" || units == "mpa_kpa" {
        1000.0
    } else {
        KGCM2
    };
    let fs_unit = if units == "mpa_kpa" { 1.0 } else { unit };
    let a = num(record.get("area_ratio")).unwrap_or(0.8);
    let gamma = num(record.get("unit_weight"))
        .filter(|x| *x != 0.0)
        .unwrap_or(18.0);
    let nkt = num(record.get("nkt")).filter(|x| *x != 0.0).unwrap_or(15.0);
    let gw = num(record.get("gw_depth")).unwrap_or(0.0);
    let has_u = readings.iter().any(|r| num(r.get("u2")).is_some());

    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut profile: Vec<Point> = Vec::new();
    let mut zone_len: Vec<(i64, f64)> = Vec::new();
    let mut last_depth = 0.0;
    for (z, r) in &keyed {
        let z = *z;
        let qc = py::float_at(r, "qc")? * unit;
        let fs = num(r.get("fs")).filter(|x| *x != 0.0).unwrap_or(0.0) * fs_unit;
        let u2 = num(r.get("u2"));
        let qt = qc + u2.map_or(0.0, |u| u * (1.0 - a));
        let sv = gamma * z;
        let u0 = GAMMA_W * py::max2(0.0, z - gw);
        let sv_eff = sv - u0;
        let rf = if qt > 0.0 && fs > 0.0 {
            Some(fs / qt * 100.0)
        } else {
            None
        };
        let bq = match u2 {
            Some(u) if qt - sv > 0.0 => Some((u - u0) / (qt - sv)),
            _ => None,
        };
        let res = normalised(qt, fs, sv, sv_eff)?;
        let ic = res.ic;
        let zone = ic.map(zone_of);
        let su = match ic {
            Some(i) if i > 2.6 && qt > sv => Some((qt - sv) / nkt),
            _ => None,
        };
        let phi = match (ic, res.qtn) {
            (Some(i), Some(q)) if i < 2.6 && q != 0.0 && q > 0.0 => {
                Some(17.6 + 11.0 * py::log10(q)?)
            }
            _ => None,
        };
        if let Some((number, _)) = zone {
            let add = py::max2(0.0, z - last_depth);
            match zone_len.iter_mut().find(|(k, _)| *k == number) {
                Some((_, v)) => *v += add,
                None => zone_len.push((number, 0.0 + add)),
            }
        }
        last_depth = z;
        profile.push(Point {
            z,
            qt: qt / 1000.0,
            bq,
            ic,
        });
        rows.push(vec![
            Value::from(z),
            opt(rnd(Some(qt / 1000.0), 3)),
            opt(rnd(rf, 3)),
            if has_u { opt(rnd(bq, 3)) } else { Value::Null },
            opt(rnd(ic, 3)),
            zone.map_or(Value::Null, |(n, _)| int(n)),
            opt(rnd(su, 3)),
            opt(rnd(phi, 3)),
        ]);
    }

    let total = py_sum(&zone_len.iter().map(|(_, v)| *v).collect::<Vec<_>>());
    let total = if total != 0.0 { total } else { 1.0 };
    let length_of = |number: i64| zone_len.iter().find(|(k, _)| *k == number).map(|(_, v)| *v);
    let zone_rows: Vec<Vec<Value>> = ZONES
        .iter()
        .filter(|(_, number, _)| length_of(*number).is_some_and(|v| v != 0.0))
        .map(|(_, number, name)| {
            let len = length_of(*number).unwrap_or(0.0);
            vec![
                int(*number),
                s(*name),
                opt(rnd(Some(len), 3)),
                opt(rnd(Some(len / total * 100.0), 3)),
            ]
        })
        .collect();
    let mut dominant: Option<(i64, f64)> = None;
    for &(k, v) in &zone_len {
        if dominant.is_none_or(|(_, best)| v > best) {
            dominant = Some((k, v));
        }
    }
    let dominant = dominant.map(|(k, _)| k);
    let max_qt = py::max_of(&profile.iter().map(|p| p.qt).collect::<Vec<_>>()).unwrap_or(0.0);
    let thin_profile = thin(
        &profile
            .iter()
            .map(|p| (p.z, p.qt, p.bq, p.ic))
            .collect::<Vec<_>>(),
        400,
    );
    let first_z = profile.first().map_or(0.0, |p| p.z);
    let last_z = profile.last().map_or(0.0, |p| p.z);
    let depth_axis = || axis("Depth (m)", false, true);
    let mut charts = vec![
        chart(
            "Corrected cone resistance qt",
            axis("qt (MPa)", false, false),
            depth_axis(),
            vec![series(
                "qt",
                &thin_profile
                    .iter()
                    .map(|p| (Some(p.1), Some(p.0)))
                    .collect::<Vec<_>>(),
                "line",
                false,
            )],
        ),
        chart(
            "Soil behaviour type index Ic",
            axis("Ic", false, false),
            depth_axis(),
            vec![
                series(
                    "Ic",
                    &thin_profile
                        .iter()
                        .filter(|p| p.3.is_some())
                        .map(|p| (p.3, Some(p.0)))
                        .collect::<Vec<_>>(),
                    "line",
                    false,
                ),
                series(
                    "Ic = 2.6",
                    &[(Some(2.6), Some(first_z)), (Some(2.6), Some(last_z))],
                    "line",
                    true,
                ),
            ],
        ),
    ];
    if has_u {
        charts.push(chart(
            "Pore pressure ratio Bq",
            axis("Bq", false, false),
            depth_axis(),
            vec![series(
                "Bq",
                &thin_profile
                    .iter()
                    .filter(|p| p.2.is_some())
                    .map(|p| (p.2, Some(p.0)))
                    .collect::<Vec<_>>(),
                "line",
                false,
            )],
        ));
    }
    let mut values: Vec<Item> = vec![
        item("Maximum qt", opt(rnd(Some(max_qt), 3)), "MPa"),
        item("Final depth", opt(rnd(Some(last_z), 4)), "m"),
    ];
    if let Some(d) = dominant {
        let name = ZONES
            .iter()
            .find(|(_, z, _)| *z == d)
            .map_or("", |(_, _, n)| n);
        values.push(item("Dominant soil behaviour", s(name), ""));
    }
    let tables = vec![
        table(
            "Soil behaviour type (Robertson 2009)",
            &["Zone", "Soil behaviour", "Thickness (m)", "Share (%)"],
            zone_rows,
            None,
            None,
        ),
        table(
            "Interpretation",
            &[
                "Depth (m)",
                "qt (MPa)",
                "Rf (%)",
                "Bq",
                "Ic",
                "Zone",
                "su (kPa)",
                "φ' (°)",
            ],
            thin(&rows, 300),
            None,
            None,
        ),
    ];
    let mut notes: Vec<String> = [
        "qt = qc + u2 (1 − a); without u2, qt = qc.",
        "Unit weight is taken as constant with depth; pore pressure is hydrostatic below the groundwater level.",
        "su = (qt − σv0) / Nkt for Ic > 2.6; φ' = 17.6 + 11 log Qtn (Kulhawy & Mayne) for Ic < 2.6.",
        "Preliminary estimate only; results must be checked by a qualified geotechnical engineer.",
    ]
    .iter()
    .map(|n| n.to_string())
    .collect();
    let dis = dissipation(record, gw)?;
    let mut t50 = None;
    if let Some(dis) = dis {
        values.extend(dis.values);
        charts.push(dis.chart);
        notes.extend(dis.notes);
        t50 = dis.t50;
    }
    let mut summary = vec![item("Maximum qt", opt(rnd(Some(max_qt), 3)), "MPa")];
    if let Some(d) = dominant {
        summary.push(item("Zone", int(d), ""));
    }
    if let Some(t) = t50 {
        summary.push(item("t50", opt(Some(t)), "s"));
    }
    Ok(Calc {
        summary,
        values,
        tables,
        charts,
        notes,
        method: "Robertson (2009) normalised soil behaviour type; Teh & Houlsby (1991) dissipation"
            .into(),
        lab: None,
    }
    .to_value())
}

struct Dissipation {
    values: Vec<Item>,
    chart: Value,
    notes: Vec<String>,
    t50: Option<f64>,
}

fn dissipation(record: &Data, gw: f64) -> CalcResult<Option<Dissipation>> {
    let mut data: Vec<(f64, f64)> = py::get_rows(record.get("dissipation"))?
        .iter()
        .filter_map(|r| match (num(r.get("time")), num(r.get("u2"))) {
            (Some(t), Some(u)) if t >= 0.0 => Some((t, u)),
            _ => None,
        })
        .collect();
    data.sort_by(py::cmp_pair);
    if data.len() < 3 {
        return Ok(None);
    }
    let depth = num(record.get("dissipation_depth"));
    let u0 = depth.map(|d| GAMMA_W * py::max2(0.0, (if d != 0.0 { d } else { 0.0 }) - gw));
    let ui = py::max_of(&data[..3].iter().map(|(_, u)| *u).collect::<Vec<_>>()).unwrap_or(0.0);
    let mut values = vec![item(
        "Initial pore pressure ui",
        opt(rnd(Some(ui), 3)),
        "kPa",
    )];
    let mut notes = vec![
        "t50 from the time at 50% dissipation between the initial and the hydrostatic pressure."
            .to_string(),
    ];
    let mut t50: Option<f64> = None;
    match u0 {
        Some(u0) if ui > u0 => {
            let u50 = u0 + (ui - u0) / 2.0;
            for i in 1..data.len() {
                let (p0, p1) = (data[i - 1].1, data[i].1);
                if p0 >= u50 && u50 >= p1 {
                    let t0 = py::max2(data[i - 1].0, 0.01);
                    let t1 = py::max2(data[i].0, 0.01);
                    let frac = if p0 != p1 {
                        (p0 - u50) / (p0 - p1)
                    } else {
                        0.0
                    };
                    let l0 = py::log10(t0)?;
                    t50 = Some(py::pow(10.0, l0 + frac * (py::log10(t1)? - l0))?);
                    break;
                }
            }
            values.push(item(
                "Hydrostatic pressure u0",
                opt(rnd(Some(u0), 3)),
                "kPa",
            ));
            if let Some(t) = t50 {
                let ir = num(record.get("rigidity_index"))
                    .filter(|x| *x != 0.0)
                    .unwrap_or(100.0);
                let radius_cm: f64 = 1.784; // 10 cm² cone
                let ch = py::div(0.245 * radius_cm.powf(2.0) * py::sqrt(ir)?, t)?; // cm²/s
                values.push(item("t50", opt(rnd(Some(t), 3)), "s"));
                values.push(item(
                    "ch (Teh & Houlsby)",
                    opt(rnd(Some(ch * 3153.6), 3)),
                    "m²/year",
                ));
                notes.push(
                    "ch = T50* r² √Ir / t50 with T50* = 0.245 and r = 1.784 cm (10 cm² cone)."
                        .into(),
                );
            } else {
                notes.push("50% dissipation was not reached during the test.".into());
            }
        }
        _ => notes
            .push("Enter the test depth (above the groundwater level u0 = 0) to find t50.".into()),
    }
    let u2_points: Vec<(Option<f64>, Option<f64>)> = data
        .iter()
        .map(|&(t, u)| (Some(py::max2(t, 0.1)), Some(u)))
        .collect();
    let u0_series = match u0 {
        Some(u0) => series(
            "u0",
            &[
                (Some(py::max2(data[0].0, 0.1)), Some(u0)),
                (Some(py::max2(data[data.len() - 1].0, 0.1)), Some(u0)),
            ],
            "line",
            true,
        ),
        None => series("u0", &[], "line", false),
    };
    let ch_chart = chart(
        "Dissipation",
        axis("Time (s)", true, false),
        axis("u2 (kPa)", false, false),
        vec![series("u2", &u2_points, "line", false), u0_series],
    );
    let t50 = match t50 {
        Some(t) if t != 0.0 => rnd(Some(t), 3),
        _ => None,
    };
    Ok(Some(Dissipation {
        values,
        chart: ch_chart,
        notes,
        t50,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cpt(extra: Value) -> Data {
        let readings: Vec<Value> = (1..60)
            .map(|i| {
                let depth = crate::calcbase::py_round(0.2 * i as f64, 2);
                let qc = if i < 40 {
                    json!(5.0 + i as f64 * 0.5)
                } else {
                    json!(120)
                };
                let fs = if i < 40 { 0.3 } else { 1.0 };
                json!({"depth": depth, "qc": qc, "fs": fs})
            })
            .collect();
        let mut out = json!({"readings": readings, "gw_depth": 1.0, "qc_unit": "kgcm2"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Value::Object(extra) = extra {
            out.extend(extra);
        }
        out
    }

    // Port of tests/test_tools.py::test_cpt_interpretation_zones_and_dissipation
    #[test]
    fn cpt_interpretation_zones_and_dissipation() {
        let out = interpret(&cpt(json!({}))).unwrap();
        assert!(out["summary"].as_str().unwrap().contains("Maximum qt"));
        let zones: Vec<i64> = out["tables"][0]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[0].as_i64().unwrap())
            .collect();
        assert!(zones.contains(&3) || zones.contains(&4));
        assert!([5, 6, 7].iter().any(|z| zones.contains(z)));
        let dis: Vec<Value> = [1.0f64, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1200.0]
            .iter()
            .map(|t| json!({"time": t, "u2": 70.0 + 300.0 * (-t / 120.0).exp()}))
            .collect();
        let out = interpret(&cpt(json!({"dissipation_depth": 8.0, "dissipation": dis}))).unwrap();
        let get = |label: &str| {
            out["values"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["label"] == label)
                .map(|v| v["value"].as_f64().unwrap())
                .unwrap()
        };
        let t50 = get("t50");
        assert!(t50 > 30.0 && t50 < 200.0);
        assert!(get("ch (Teh & Houlsby)") > 0.0);
        let one = json!({"readings": [{"depth": 1, "qc": 2}]})
            .as_object()
            .cloned()
            .unwrap();
        assert!(interpret(&one).is_err());
    }
}
