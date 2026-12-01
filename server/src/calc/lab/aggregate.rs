//! Aggregate and rock: 05.16 Los Angeles abrasion, 05.17 sulfate soundness, 05.18 slake durability.

use super::basic::lab_map;
use super::py::{self, fail, fget};
use super::*;
use crate::calcbase::{axis, chart, int, item, num, py_sum, s, series_xy, table, Calc};

/// Size fractions of a grading: (passing mm, retained mm, mass g).
pub type Grading = &'static [(f64, f64, f64)];

/// The Los Angeles gradings by name.
pub const LA_GRADINGS: &[(&str, Grading)] = &[
    (
        "A",
        &[
            (37.5, 25.0, 1250.0),
            (25.0, 19.0, 1250.0),
            (19.0, 12.5, 1250.0),
            (12.5, 9.5, 1250.0),
        ],
    ),
    ("B", &[(19.0, 12.5, 2500.0), (12.5, 9.5, 2500.0)]),
    ("C", &[(9.5, 6.3, 2500.0), (6.3, 4.75, 2500.0)]),
    ("D", &[(4.75, 2.36, 5000.0)]),
    (
        "1",
        &[
            (75.0, 63.0, 2500.0),
            (63.0, 50.0, 2500.0),
            (50.0, 37.5, 5000.0),
        ],
    ),
    ("2", &[(50.0, 37.5, 5000.0), (37.5, 25.0, 5000.0)]),
    ("3", &[(37.5, 25.0, 5000.0), (25.0, 19.0, 5000.0)]),
];

/// 05.16 Los Angeles abrasion loss of coarse aggregate (ASTM C131 / C535).
pub fn la_abrasion(data: &Data) -> CalcResult<Value> {
    let grading = choice(data, "grading", "A");
    let fr: Vec<&Row> = rows(data, "fractions")
        .into_iter()
        .filter(|r| num(r.get("mass_1")).is_some() || num(r.get("mass_2")).is_some())
        .collect();
    if fr.is_empty() {
        return fail("Enter the masses of the size fractions");
    }
    let mut losses: Vec<f64> = Vec::new();
    let mut trials: Vec<(i64, f64, f64, f64)> = Vec::new();
    for trial in [1, 2] {
        let masses: Vec<f64> = fr
            .iter()
            .filter_map(|r| num(r.get(&format!("mass_{trial}"))))
            .collect();
        let a = py_sum(&masses);
        let b = opt_num(data, &format!("retained_{trial}"), None);
        if a <= 0.0 {
            continue;
        }
        let Some(b) = b else {
            return fail("Mass retained on the 1.70 mm sieve (No. 12) is required");
        };
        if b > a {
            return fail("The mass after the test must not exceed the mass before the test");
        }
        let loss = (a - b) / a * 100.0;
        losses.push(loss);
        trials.push((trial, a, b, loss));
    }
    if losses.is_empty() {
        return fail("Enter the masses of the size fractions");
    }
    let loss = py_sum(&losses) / losses.len() as f64;
    let mut notes = vec!["Loss = (a − b) / a with a the mass before the test and b the mass retained on the 1.70 mm (No. 12) sieve.".to_string()];
    if let Some((_, spec)) = LA_GRADINGS.iter().find(|(k, _)| *k == grading) {
        let nominal: f64 = spec.iter().map(|f| f.2).sum();
        let matches = |r: &Row| -> bool {
            match (num(r.get("passing")), num(r.get("retained"))) {
                (Some(p), Some(q)) => spec
                    .iter()
                    .any(|(sp, sq, _)| (p - sp).abs() <= 0.05 * sp && (q - sq).abs() <= 0.05 * sq),
                _ => false,
            }
        };
        if !fr.iter().all(|r| matches(r)) || fr.len() != spec.len() {
            notes.push("The size fractions do not match the chosen grading.".into());
        }
        if trials
            .iter()
            .any(|(_, a, _, _)| (a - nominal).abs() > 0.01 * nominal)
        {
            notes.push("The total mass differs from the mass required by the grading.".into());
        }
    }
    let large = matches!(grading.as_str(), "1" | "2" | "3");
    let revs = match opt_num(data, "revolutions", None) {
        Some(r) if r != 0.0 => py::py_int(r)?,
        _ => {
            if large {
                1000
            } else {
                500
            }
        }
    };
    let values = vec![
        item("Abrasion loss", rf(loss, 2), "%"),
        item("Revolutions", int(revs), ""),
    ];
    let tbl = table(
        "Trials",
        &[
            "Trial",
            "Mass before test a (g)",
            "Mass retained b (g)",
            "Loss (%)",
        ],
        trials
            .iter()
            .map(|(t, a, b, l)| vec![int(*t), cell(*a), cell(*b), rf(*l, 2)])
            .collect(),
        None,
        None,
    );
    let method = if large {
        "ASTM C535 large coarse aggregate"
    } else {
        "ASTM C131 Los Angeles machine"
    };
    Ok(Calc {
        summary: vec![item("Loss", rf(loss, 2), "%")],
        values,
        tables: vec![tbl],
        charts: vec![],
        notes,
        method: method.into(),
        lab: Some(lab_map(vec![("loss", rf(loss, 2))])),
    }
    .to_value())
}

/// `list(dict.fromkeys(items))`: the items without repeats, in first-seen order.
pub(crate) fn unique(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for it in items {
        if !out.contains(&it) {
            out.push(it);
        }
    }
    out
}

/// 05.17 Weighted loss of aggregate after sulfate soundness cycles (ASTM C88).
pub fn soundness(data: &Data) -> CalcResult<Value> {
    let fr: Vec<&Row> = rows(data, "fractions")
        .into_iter()
        .filter(|r| num(r.get("grading")).is_some())
        .collect();
    if fr.is_empty() {
        return fail("Enter the grading of each size fraction");
    }
    let mut losses: Vec<Option<f64>> = Vec::new();
    for r in &fr {
        let (before, after) = (num(r.get("mass_before")), num(r.get("mass_after")));
        let (Some(before), Some(after)) = (before, after) else {
            losses.push(None);
            continue;
        };
        if before <= 0.0 {
            return fail("The mass before the test must be greater than zero");
        }
        if after > before {
            return fail("The mass after the test must not exceed the mass before the test");
        }
        losses.push(Some((before - after) / before * 100.0));
    }
    if losses.iter().all(Option::is_none) {
        return fail("Enter the masses before and after the test");
    }
    let mut notes = vec![
        "Weighted loss = Σ (loss of each fraction × its share of the original grading)."
            .to_string(),
    ];
    let mut filled = losses.clone();
    for (i, v) in losses.iter().enumerate() {
        if v.is_none() {
            // ASTM C88: an untested fraction takes the average loss of the next smaller and larger fractions.
            let prev = if i > 0 { losses[i - 1] } else { None };
            let next = losses.get(i + 1).copied().flatten();
            let near: Vec<f64> = [prev, next].into_iter().flatten().collect();
            filled[i] = Some(if near.is_empty() {
                0.0
            } else {
                py_sum(&near) / near.len() as f64
            });
            notes.push(
                "Untested fractions take the average loss of the neighbouring fractions.".into(),
            );
        }
    }
    let mut total = 0.0;
    let mut table_rows = Vec::new();
    for ((r, loss), raw_loss) in fr.iter().zip(&filled).zip(&losses) {
        let weighted = py::f_or(*loss, 0.0) * fget(r, "grading")? / 100.0;
        total += weighted;
        table_rows.push(vec![
            py::v_or(r.get("size"), s("")),
            cell(fget(r, "grading")?),
            cell_opt(num(r.get("mass_before"))),
            cell_opt(num(r.get("mass_after"))),
            rv(*raw_loss, 2),
            rf(weighted, 2),
        ]);
    }
    if choice(data, "aggregate", "fine") == "fine" {
        notes.push("For fine aggregate, material finer than 0.300 mm counts as zero loss.".into());
    }
    let tbl = table(
        "Size fractions",
        &[
            "Size fraction",
            "Grading (%)",
            "Mass before (g)",
            "Mass after (g)",
            "Loss (%)",
            "Weighted loss (%)",
        ],
        table_rows,
        None,
        None,
    );
    let method = if choice(data, "solution", "sodium") == "magnesium" {
        "ASTM C88 soundness, magnesium sulfate"
    } else {
        "ASTM C88 soundness, sodium sulfate"
    };
    Ok(Calc {
        summary: vec![item("Loss", rf(total, 2), "%")],
        values: vec![item("Weighted loss", rf(total, 2), "%")],
        tables: vec![tbl],
        charts: vec![],
        notes: unique(notes),
        method: method.into(),
        lab: Some(lab_map(vec![("loss", rf(total, 2))])),
    }
    .to_value())
}

fn durability(id2: f64) -> &'static str {
    for (limit, name) in [
        (30.0, "Very low"),
        (60.0, "Low"),
        (85.0, "Medium"),
        (95.0, "Medium high"),
        (98.0, "High"),
    ] {
        if id2 < limit {
            return name;
        }
    }
    "Very high"
}

/// 05.18 Slake durability index of weak rock after each cycle (ASTM D4644).
pub fn slake_durability(data: &Data) -> CalcResult<Value> {
    let b = need_pos(
        data,
        "m_dry_before",
        "Drum + oven-dried sample before the first cycle",
    )?;
    let c = need_pos(data, "m_drum", "Drum mass")?;
    if b <= c {
        return fail("The drum with the sample must weigh more than the empty drum");
    }
    let a = opt_num(data, "m_natural", None);
    let w = a.map(|a| (a - b) / (b - c) * 100.0);
    let mut cycles: Vec<(i64, f64)> = Vec::new();
    for r in rows(data, "cycles") {
        if num(r.get("cycle")).is_some() && num(r.get("m_after")).is_some() {
            let n = py::py_int(fget(r, "cycle")?)?;
            cycles.push((n, fget(r, "m_after")?));
        }
    }
    cycles.sort_by(|x, y| x.0.cmp(&y.0).then(py::cmp_f(x.1, y.1)));
    if cycles.is_empty() {
        return fail("Enter the mass after at least one cycle");
    }
    // dict insertion order: first appearance of each cycle, the value of the last one.
    let mut ids: Vec<(i64, f64)> = Vec::new();
    for (n, m) in &cycles {
        if *m > b {
            return fail("The retained mass must not exceed the mass before the test");
        }
        let v = (m - c) / (b - c) * 100.0;
        match ids.iter_mut().find(|(k, _)| k == n) {
            Some(entry) => entry.1 = v,
            None => ids.push((*n, v)),
        }
    }
    let id_of = |n: i64| ids.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
    let mut values = Vec::new();
    if w.is_some() {
        values.push(item("Natural water content", rv(w, 2), "%"));
    }
    for (n, v) in &ids {
        values.push(item(
            format!("Slake durability index Id{n}"),
            rf(*v, 2),
            "%",
        ));
    }
    let mut notes = vec![
        "Id = (mass retained after the cycle − drum) / (oven-dried sample before the test − drum)."
            .to_string(),
    ];
    if let Some(id2) = id_of(2) {
        values.push(item("Durability (Gamble)", s(durability(id2)), ""));
    } else {
        notes.push("The second-cycle index Id2 is the standard result; enter the mass after the second cycle.".into());
    }
    let frag = choice(data, "fragment_type", "");
    if !frag.is_empty() {
        values.push(item("Fragment type", s(frag), ""));
    }
    let tbl = table(
        "Cycles",
        &[
            "Cycle",
            "Drum + retained sample (g)",
            "Slake durability index (%)",
        ],
        cycles
            .iter()
            .map(|(n, m)| vec![int(*n), cell(*m), rv(id_of(*n), 2)])
            .collect(),
        None,
        None,
    );
    let mut pts = vec![(0.0, 100.0)];
    pts.extend(
        cycles
            .iter()
            .map(|(n, _)| (*n as f64, id_of(*n).unwrap_or(f64::NAN))),
    );
    let ch = chart(
        "Slake durability",
        axis("Cycle", false, false),
        axis("Slake durability index (%)", false, false),
        vec![series_xy("Id", &pts, "both", false)],
    );
    let summary = if id_of(2).is_some() {
        vec![item("Id2", rv(id_of(2), 2), "%")]
    } else {
        let last = cycles[cycles.len() - 1].0;
        vec![item(format!("Id{last}"), rv(id_of(last), 2), "%")]
    };
    Ok(Calc {
        summary,
        values,
        tables: vec![tbl],
        charts: vec![ch],
        notes,
        method: "ASTM D4644 slake durability".into(),
        lab: Some(lab_map(vec![
            ("id1", rv(id_of(1), 2)),
            ("id2", rv(id_of(2), 2)),
            ("w", rv(w, 2)),
        ])),
    }
    .to_value())
}
