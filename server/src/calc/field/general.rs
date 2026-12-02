//! 01 General: coordinate table, work instruction, daily report, HSE report.

use serde_json::Value;

use super::{
    c, co, fx, label_of, n, pts, r, rows, strings, txt, Ordered, DELAY_CAUSES, TEST_OPTIONS,
    UNIT_OPTIONS,
};
use crate::calc::py;
use crate::calcbase::{
    axis, chart, float, int, item, num, py_sum, rnd, s, series, table, Calc, CalcError, CalcResult,
    Data, Item,
};
use crate::geo;

/// Lagging indicators of the HSE report.
pub const LAGGING: [(&str, &str); 10] = [
    ("near_miss", "Near miss"),
    ("first_aid", "First aid case"),
    ("mtc", "Medical treatment case (MTC)"),
    ("rwdc", "Restricted work day case (RWDC)"),
    ("lwdc", "Lost work day case (LWDC)"),
    ("fatality", "Fatality"),
    ("vehicle", "Motor vehicle accident"),
    ("property", "Property damage"),
    ("environment", "Environmental damage"),
    ("illness", "Occupational illness"),
];

/// `int(num(value) or 0) or None`.
fn zone_of(value: Option<&Value>) -> CalcResult<Option<i64>> {
    let z = py::int_of(py::or(num(value), 0.0))?;
    Ok(if z == 0 { None } else { Some(z) })
}

fn outside(_: CalcError) -> CalcError {
    CalcError::new("The coordinates are outside the valid range")
}

/// 01.01 coordinate table: latitude/longitude and UTM in both directions (WGS84).
pub fn coordinates(data: &Data) -> CalcResult<Value> {
    let default_zone = zone_of(data.get("zone"))?;
    let default_hemi = {
        let h = py::txt(data.get("hemisphere"));
        if h.is_empty() {
            "S".to_string()
        } else {
            h
        }
    };
    let mut out_rows: Vec<Vec<Value>> = Vec::new();
    let mut plan: Ordered<Vec<(f64, f64)>> = Ordered::default();
    let mut total_depth = 0.0;
    let mut has_depth = false;
    for row in rows(data, "points")? {
        let (lat, lon) = (n(row, "latitude"), n(row, "longitude"));
        let (e, nn) = (n(row, "easting"), n(row, "northing"));
        let zone = zone_of(row.get("zone"))?.or(default_zone);
        let hemi = {
            let h = txt(row, "hemisphere");
            if h.is_empty() {
                default_hemi.clone()
            } else {
                h
            }
        };
        let (lat, lon, e, nn, zone, hemi) = if let (Some(lat), Some(lon)) = (lat, lon) {
            let utm = geo::to_utm(lat, lon, zone).map_err(outside)?;
            (
                lat,
                lon,
                utm.easting,
                utm.northing,
                utm.zone,
                utm.hemisphere.to_string(),
            )
        } else if let (Some(e), Some(nn)) = (e, nn) {
            let Some(zone) = zone else {
                return Err(CalcError::new(
                    "Enter the UTM zone for points given as easting and northing",
                ));
            };
            if !(100000.0..=900000.0).contains(&e) {
                return Err(CalcError::new(
                    "A UTM easting must be between 100000 and 900000 m (six digits)",
                ));
            }
            if !(0.0..=10000000.0).contains(&nn) {
                return Err(CalcError::new(
                    "A UTM northing must be between 0 and 10000000 m",
                ));
            }
            let ll = geo::from_utm(e, nn, zone, &hemi).map_err(outside)?;
            (ll.latitude, ll.longitude, e, nn, zone, hemi)
        } else {
            continue;
        };
        let depth = n(row, "planned_depth");
        if let Some(d) = depth {
            total_depth += d;
            has_depth = true;
        }
        plan.entry(&format!("{zone}{hemi}"), Vec::new).push((e, nn));
        out_rows.push(vec![
            s(txt(row, "point")),
            fx(Some(lat), 8),
            fx(Some(lon), 8),
            s(geo::dms(lat, "N", "S")),
            s(geo::dms(lon, "E", "W")),
            s(format!("{zone}{hemi}")),
            fx(Some(e), 3),
            fx(Some(nn), 3),
            fx(n(row, "elevation"), 3),
            co(n(row, "chainage")),
            co(depth),
            s(txt(row, "description")),
        ]);
    }
    if out_rows.is_empty() {
        return Err(CalcError::new(
            "Enter at least one point with latitude/longitude or easting/northing",
        ));
    }
    let mut notes =
        strings(&["Coordinates are converted on the WGS84 ellipsoid with the UTM projection."]);
    let mut charts = Vec::new();
    if plan.items.len() == 1 {
        charts.push(chart(
            "Point plan (UTM)",
            axis("Easting (m)", false, false),
            axis("Northing (m)", false, false),
            vec![series("Points", &pts(&plan.items[0].1), "points", false)],
        ));
    } else {
        notes.push("The points lie in more than one UTM zone, so no plan is drawn.".into());
    }
    let count = out_rows.len() as i64;
    let mut values = vec![item("Points", int(count), "")];
    if has_depth {
        values.push(item("Total planned depth", r(Some(total_depth), 5), "m"));
    }
    Ok(Calc {
        summary: vec![
            item("Points", int(count), ""),
            item(
                "Total planned depth",
                if has_depth {
                    r(Some(total_depth), 5)
                } else {
                    Value::Null
                },
                "m",
            ),
        ],
        values,
        tables: vec![table(
            "Coordinates",
            &[
                "Point",
                "Latitude (°)",
                "Longitude (°)",
                "Latitude (DMS)",
                "Longitude (DMS)",
                "UTM zone",
                "Easting (m)",
                "Northing (m)",
                "Elevation (m)",
                "Chainage (m)",
                "Planned depth (m)",
                "Description",
            ],
            out_rows,
            Some(&[
                "Point",
                "Easting (m)",
                "Northing (m)",
                "Elevation (m)",
                "Planned depth (m)",
            ]),
            None,
        )],
        charts,
        notes,
        method: "WGS84 geographic to UTM conversion".into(),
        lab: None,
    }
    .to_value())
}

/// 01.02 field work instruction: points per rig and per test, planned depth.
pub fn work_instruction(data: &Data) -> CalcResult<Value> {
    let mut per_machine: Ordered<[f64; 2]> = Ordered::default();
    let mut per_test: Ordered<i64> = Ordered::default();
    let mut total = 0.0;
    let mut count = 0i64;
    for row in rows(data, "points")? {
        if txt(row, "point").is_empty() {
            continue;
        }
        count += 1;
        let depth = py::or(n(row, "planned_depth"), 0.0);
        total += depth;
        let machine = {
            let m = txt(row, "machine");
            if m.is_empty() {
                "-".to_string()
            } else {
                m
            }
        };
        let m = per_machine.entry(&machine, || [0.0, 0.0]);
        m[0] += 1.0;
        m[1] += depth;
        let test = {
            let t = txt(row, "test");
            if t.is_empty() {
                "other".to_string()
            } else {
                t
            }
        };
        *per_test.entry(&test, || 0) += 1;
    }
    if count == 0 {
        return Err(CalcError::new("Enter at least one point"));
    }
    Ok(Calc {
        summary: vec![
            item("Points", int(count), ""),
            item("Total planned depth", r(Some(total), 5), "m"),
        ],
        values: vec![
            item("Points", int(count), ""),
            item("Total planned depth", r(Some(total), 5), "m"),
            item("Rigs / teams", int(per_machine.items.len() as i64), ""),
        ],
        tables: vec![
            table(
                "Points per rig",
                &["Rig / team", "Points", "Planned depth (m)"],
                per_machine
                    .items
                    .iter()
                    .map(|(k, v)| vec![s(k), int(v[0] as i64), c(v[1])])
                    .collect(),
                None,
                None,
            ),
            table(
                "Points per test",
                &["Test", "Points"],
                per_test
                    .items
                    .iter()
                    .map(|(k, v)| vec![s(label_of(&TEST_OPTIONS, k).unwrap_or(k)), int(*v)])
                    .collect(),
                None,
                None,
            ),
        ],
        method: "Totals of the planned points".into(),
        ..Default::default()
    }
    .to_value())
}

/// 01.03 daily report: drilling progress (cumulative = previous + today), manpower, summary.
pub fn daily_report(data: &Data) -> CalcResult<Value> {
    let mut drows: Vec<Vec<Value>> = Vec::new();
    let mut sums = [0.0f64; 6]; // today depth, cum depth, today spt, cum spt, cum uds, cum ds
    for row in rows(data, "drilling")? {
        let name = txt(row, "borehole");
        if name.is_empty() {
            continue;
        }
        let plan = n(row, "plan_depth");
        let prev_d = py::or(n(row, "prev_depth"), 0.0);
        let today_d = py::or(n(row, "today_depth"), 0.0);
        let cum_d = prev_d + today_d;
        let cum = |k: &str| {
            py::or(n(row, &format!("prev_{k}")), 0.0) + py::or(n(row, &format!("today_{k}")), 0.0)
        };
        let (cum_spt, cum_uds, cum_ds) = (cum("spt"), cum("uds"), cum("ds"));
        let today_spt = py::or(n(row, "today_spt"), 0.0);
        let progress = match plan {
            Some(p) if p != 0.0 => Some(cum_d / p * 100.0),
            _ => None,
        };
        drows.push(vec![
            s(&name),
            co(plan),
            c(prev_d),
            c(today_d),
            c(cum_d),
            r(progress, 4),
            c(today_spt),
            c(cum_spt),
            c(cum_uds),
            c(cum_ds),
            s(txt(row, "remarks")),
        ]);
        for (i, v) in [today_d, cum_d, today_spt, cum_spt, cum_uds, cum_ds]
            .into_iter()
            .enumerate()
        {
            sums[i] += v;
        }
    }
    let has_drilling = !drows.is_empty();
    if has_drilling {
        drows.push(vec![
            s("Total"),
            Value::Null,
            Value::Null,
            c(sums[0]),
            c(sums[1]),
            Value::Null,
            c(sums[2]),
            c(sums[3]),
            c(sums[4]),
            c(sums[5]),
            s(""),
        ]);
    }
    let manpower: Vec<(String, f64)> = rows(data, "manpower")?
        .into_iter()
        .filter(|row| !txt(row, "role").is_empty())
        .map(|row| (txt(row, "role"), py::or(n(row, "qty"), 0.0)))
        .collect();
    let total_people = py_sum(&manpower.iter().map(|(_, q)| *q).collect::<Vec<_>>());
    let mut srows: Vec<Vec<Value>> = Vec::new();
    for row in rows(data, "summary")? {
        let job = txt(row, "job");
        if job.is_empty() {
            continue;
        }
        let qty = n(row, "qty");
        let fin = py::or(n(row, "finish"), 0.0);
        let unit = txt(row, "unit");
        let progress = match qty {
            Some(q) if q != 0.0 => rnd(Some(fin / q * 100.0), 4),
            _ => None,
        };
        srows.push(vec![
            s(job),
            co(qty),
            c(fin),
            s(label_of(&UNIT_OPTIONS, &unit).map_or(unit.clone(), str::to_string)),
            co(progress),
        ]);
    }
    let delays: Vec<_> = rows(data, "delays")?
        .into_iter()
        .filter(|row| !txt(row, "cause").is_empty())
        .collect();
    let materials: Vec<_> = rows(data, "materials")?
        .into_iter()
        .filter(|row| !txt(row, "material").is_empty())
        .collect();
    let crew = num(data.get("crew_count"));
    let fit = py::txt(data.get("fit_for_work"));
    if drows.is_empty()
        && manpower.is_empty()
        && srows.is_empty()
        && delays.is_empty()
        && materials.is_empty()
        && crew.is_none()
        && fit.is_empty()
    {
        return Err(CalcError::new(
            "Enter drilling progress, manpower or the work summary",
        ));
    }
    let mut tables = Vec::new();
    if has_drilling {
        tables.push(table(
            "Drilling progress",
            &[
                "Borehole",
                "Plan depth (m)",
                "Previous depth (m)",
                "Today (m)",
                "Cumulative depth (m)",
                "Progress (%)",
                "SPT today",
                "SPT cumulative",
                "UDS cumulative",
                "DS cumulative",
                "Remarks",
            ],
            drows,
            Some(&[
                "Borehole",
                "Today (m)",
                "Cumulative depth (m)",
                "Progress (%)",
                "SPT today",
            ]),
            None,
        ));
    }
    if !manpower.is_empty() {
        let mut mrows: Vec<Vec<Value>> = manpower.iter().map(|(k, v)| vec![s(k), c(*v)]).collect();
        mrows.push(vec![s("Total"), c(total_people)]);
        tables.push(table("Manpower", &["Role", "Persons"], mrows, None, None));
    }
    if !srows.is_empty() {
        tables.push(table(
            "Work summary",
            &["Work item", "Quantity", "Finished", "Unit", "Progress (%)"],
            srows,
            None,
            None,
        ));
    }
    let cause_label = |row: &super::Row| {
        let cause = txt(row, "cause");
        label_of(&DELAY_CAUSES, &cause).map_or(cause.clone(), str::to_string)
    };
    let hours_lost = py_sum(
        &delays
            .iter()
            .map(|row| py::or(n(row, "hours"), 0.0))
            .collect::<Vec<_>>(),
    );
    if !delays.is_empty() {
        let mut per_cause: Ordered<f64> = Ordered::default();
        for row in &delays {
            *per_cause.entry(&cause_label(row), || 0.0) += py::or(n(row, "hours"), 0.0);
        }
        let mut drows: Vec<Vec<Value>> = delays
            .iter()
            .map(|row| {
                vec![
                    s(cause_label(row)),
                    s(txt(row, "description")),
                    s(txt(row, "point")),
                    co(n(row, "hours")),
                    s(txt(row, "action")),
                ]
            })
            .collect();
        drows.push(vec![
            s("Total"),
            s(""),
            s(""),
            r(Some(hours_lost), 4),
            s(""),
        ]);
        tables.push(table(
            "Delays and obstacles",
            &[
                "Delay cause",
                "Description",
                "Point / borehole",
                "Hours lost",
                "Action taken",
            ],
            drows,
            Some(&["Delay cause", "Hours lost", "Description"]),
            None,
        ));
        if per_cause.items.len() > 1 {
            let mut ranked: Vec<&(String, f64)> = per_cause.items.iter().collect();
            ranked.sort_by(|a, b| py::cmp_f64(-a.1, -b.1));
            tables.push(table(
                "Hours lost by cause",
                &["Delay cause", "Hours lost", "Share (%)"],
                ranked
                    .iter()
                    .map(|(k, v)| {
                        vec![
                            s(k),
                            r(Some(*v), 4),
                            if hours_lost != 0.0 {
                                r(Some(v / hours_lost * 100.0), 3)
                            } else {
                                Value::Null
                            },
                        ]
                    })
                    .collect(),
                None,
                None,
            ));
        }
    }
    if !materials.is_empty() {
        tables.push(table(
            "Materials used",
            &["Material", "Quantity", "Unit", "Remarks"],
            materials
                .iter()
                .map(|row| {
                    vec![
                        s(txt(row, "material")),
                        co(n(row, "qty")),
                        s(txt(row, "unit")),
                        s(txt(row, "remarks")),
                    ]
                })
                .collect(),
            None,
            None,
        ));
    }
    let people = crew.or(if manpower.is_empty() {
        None
    } else {
        Some(total_people)
    });
    let mut notes = strings(&["Cumulative values are the previous values plus today's values; progress is the cumulative depth over the planned depth."]);
    if let (Some(crew), false) = (crew, manpower.is_empty()) {
        if (crew - total_people).abs() > 0.5 {
            notes.push(
                "The crew on site differs from the total of the manpower table; check both.".into(),
            );
        }
    }
    if fit == "no" {
        notes.push(
            "The site was not fit for work today; the reason is recorded in the site conditions."
                .into(),
        );
    } else if fit == "partly" {
        notes.push("Part of the work was stopped today; the restriction is recorded in the site conditions.".into());
    }
    if (fit == "no" || fit == "partly") && py::txt(data.get("fit_reason")).is_empty() {
        notes.push("Give the reason why the site was not fully fit for work.".into());
    }
    if hours_lost > 24.0 {
        notes.push(
            "More than 24 hours lost in one day: the hours are added over several rigs or crews."
                .into(),
        );
    }
    let mut values: Vec<Item> = Vec::new();
    if has_drilling {
        values.extend([
            item("Drilled today", r(Some(sums[0]), 5), "m"),
            item("Drilled to date", r(Some(sums[1]), 5), "m"),
            item("SPT today", float(sums[2]), ""),
        ]);
    }
    if let Some(p) = people {
        values.push(item("Manpower", float(p), "persons"));
    }
    if !delays.is_empty() {
        values.push(item("Hours lost", r(Some(hours_lost), 4), "h"));
    }
    if !fit.is_empty() {
        let label = match fit.as_str() {
            "yes" => "Yes".to_string(),
            "partly" => "Partly fit".to_string(),
            "no" => "No".to_string(),
            other => other.to_string(),
        };
        values.push(item("Site fit for work", s(label), ""));
    }
    if let Some(rain) = num(data.get("rainfall")) {
        values.push(item("Rainfall", float(rain), "mm"));
    }
    Ok(Calc {
        summary: vec![
            item(
                "Drilled today",
                if has_drilling {
                    r(Some(sums[0]), 5)
                } else {
                    Value::Null
                },
                "m",
            ),
            item(
                "Drilled to date",
                if has_drilling {
                    r(Some(sums[1]), 5)
                } else {
                    Value::Null
                },
                "m",
            ),
            item("Manpower", people.map_or(Value::Null, float), "persons"),
            item(
                "Hours lost",
                if delays.is_empty() {
                    Value::Null
                } else {
                    r(Some(hours_lost), 4)
                },
                "h",
            ),
        ],
        values,
        tables,
        notes,
        method: "Daily progress totals".into(),
        ..Default::default()
    }
    .to_value())
}

/// 01.04 daily HSE report: man-hours, indicators, LTIFR and TRIR.
pub fn hse_report(data: &Data) -> CalcResult<Value> {
    let mut mrows: Vec<Vec<Value>> = Vec::new();
    let mut nws: Vec<f64> = Vec::new();
    let mut ots: Vec<f64> = Vec::new();
    let mut today = 0.0;
    for row in rows(data, "manhours")? {
        let position = txt(row, "position");
        if position.is_empty() {
            continue;
        }
        let nw = py::or(n(row, "nw_manpower"), 0.0) * py::or(n(row, "nw_hours"), 0.0);
        let ot = py::or(n(row, "ot_manpower"), 0.0) * py::or(n(row, "ot_hours"), 0.0);
        today += nw + ot;
        nws.push(nw);
        ots.push(ot);
        mrows.push(vec![
            s(position),
            co(n(row, "nw_manpower")),
            co(n(row, "nw_hours")),
            c(nw),
            co(n(row, "ot_manpower")),
            co(n(row, "ot_hours")),
            c(ot),
            c(nw + ot),
        ]);
    }
    let monthly: Vec<(String, f64)> = rows(data, "monthly")?
        .into_iter()
        .filter(|row| !txt(row, "month").is_empty())
        .map(|row| (txt(row, "month"), py::or(n(row, "manhours"), 0.0)))
        .collect();
    let monthly_total = py_sum(&monthly.iter().map(|(_, v)| *v).collect::<Vec<_>>());
    let previous = num(data.get("previous_manhours"));
    let mut notes: Vec<String> = Vec::new();
    let project = if let Some(prev) = previous {
        notes.push(
            "Project man-hours are the man-hours before today plus today's man-hours.".into(),
        );
        prev + today
    } else if !monthly.is_empty() {
        notes.push(
            "Project man-hours are the sum of the monthly man-hours, which include today.".into(),
        );
        monthly_total
    } else {
        notes.push(
            "Enter the man-hours before today or the monthly man-hours to get the project total."
                .into(),
        );
        today
    };
    let lagging = rows(data, "lagging")?;
    let cum = |key: &str| {
        let (mut t, mut p) = (0.0, 0.0);
        for row in &lagging {
            if py::eq_str(row.get("item"), key) {
                t += py::or(n(row, "today"), 0.0);
                p += py::or(n(row, "previous"), 0.0);
            }
        }
        t + p
    };
    let mut stats: Vec<Vec<Value>> = Vec::new();
    for (group, key) in [("Leading", "leading"), ("Lagging", "lagging")] {
        for row in rows(data, key)? {
            let raw = txt(row, "item");
            let name = if key == "lagging" {
                label_of(&LAGGING, &raw).map_or(raw.clone(), str::to_string)
            } else {
                raw
            };
            if name.is_empty() {
                continue;
            }
            let t = py::or(n(row, "today"), 0.0);
            let p = py::or(n(row, "previous"), 0.0);
            stats.push(vec![
                s(group),
                s(name),
                c(t),
                c(p),
                c(t + p),
                s(txt(row, "remark")),
            ]);
        }
    }
    let lti = cum("lwdc") + cum("fatality");
    let trc = lti + cum("rwdc") + cum("mtc");
    let base = py::or(num(data.get("rate_base")), 200000.0);
    let template = py::eq_str(data.get("trir_basis"), "template");
    let ltifr = if project > 0.0 {
        Some(lti * base / project)
    } else {
        None
    };
    let trir = if project > 0.0 {
        Some((if template { lti + trc } else { trc }) * base / project)
    } else {
        None
    };
    notes.push("LTI = lost work day cases + fatalities; recordable cases = LTI + restricted work day cases + medical treatment cases.".into());
    notes.push("LTIFR = LTI × rate base / project man-hours; TRIR = recordable cases × rate base / project man-hours.".into());
    if template {
        notes.push("TRIR follows the template, which counts lost time injuries twice; use the recordable-case basis for reporting.".into());
    }
    if project <= 0.0 {
        notes.push("The rates need project man-hours above zero.".into());
    }
    let mut tables = Vec::new();
    if !mrows.is_empty() {
        mrows.push(vec![
            s("Total"),
            Value::Null,
            Value::Null,
            c(py_sum(&nws)),
            Value::Null,
            Value::Null,
            c(py_sum(&ots)),
            c(today),
        ]);
        tables.push(table(
            "Man-hours today",
            &[
                "Position",
                "Normal manpower",
                "Normal hours",
                "Normal man-hours",
                "Overtime manpower",
                "Overtime hours",
                "Overtime man-hours",
                "Total man-hours",
            ],
            mrows,
            None,
            None,
        ));
    }
    if !monthly.is_empty() {
        let mut rows_m: Vec<Vec<Value>> = monthly.iter().map(|(m, v)| vec![s(m), c(*v)]).collect();
        rows_m.push(vec![s("Total"), c(monthly_total)]);
        tables.push(table(
            "Monthly man-hours",
            &["Month", "Man-hours"],
            rows_m,
            None,
            None,
        ));
    }
    if !stats.is_empty() {
        tables.push(table(
            "HSE statistics",
            &[
                "Indicator",
                "Item",
                "Today",
                "Previous",
                "Cumulative",
                "Remark",
            ],
            stats,
            None,
            None,
        ));
    }
    Ok(Calc {
        summary: vec![
            item("Man-hours today", r(Some(today), 6), "h"),
            item("Project man-hours", r(Some(project), 7), "h"),
            item("LTIFR", r(ltifr, 3), ""),
            item("TRIR", r(trir, 3), ""),
        ],
        values: vec![
            item("Man-hours today", r(Some(today), 6), "h"),
            item("Project man-hours", r(Some(project), 7), "h"),
            item("Lost time injuries (LTI)", float(lti), ""),
            item("Recordable cases", float(trc), ""),
            item("Rate base", float(base), "h"),
            item("LTIFR", r(ltifr, 3), ""),
            item("TRIR", r(trir, 3), ""),
        ],
        tables,
        notes,
        method: "Frequency rates per rate base of man-hours".into(),
        ..Default::default()
    }
    .to_value())
}
