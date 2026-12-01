//! Distributions for the dashboard: depth ranges of the boreholes, the groundwater-encountered
//! rate, and the metres logged per soil class (USCS, ASTM D2487) in the strata (port of
//! `dashboard_charts.py`).

use serde_json::{json, Map, Value};

use crate::calcbase::{parse_py_float, py_round};
use crate::py;
use crate::records::Record;

pub const DEPTH_RANGES: [(f64, f64, &str); 5] = [
    (0.0, 10.0, "0–10 m"),
    (10.0, 20.0, "10–20 m"),
    (20.0, 30.0, "20–30 m"),
    (30.0, 50.0, "30–50 m"),
    (50.0, f64::INFINITY, "≥ 50 m"),
];

/// `float(str(value).replace(",", "."))` for a non-empty value; `None` when it is not a number
/// or NaN (infinite values are numbers here, like in Python).
pub fn num(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    let number = match value {
        Value::Number(n) => n.as_f64()?,
        other => parse_py_float(&py::str_of(other).replace(',', "."))?,
    };
    (!number.is_nan()).then_some(number)
}

/// "encountered", "not_encountered" or "not_recorded".
pub fn groundwater_state(row: &Record) -> &'static str {
    let flag = py::strip(&py::str_or_empty(row.get("GroundwaterEncountered"))).to_lowercase();
    if matches!(flag.as_str(), "true" | "yes" | "1")
        || (flag.is_empty() && num(row.get("GroundwaterDepth_m")).is_some())
    {
        return "encountered";
    }
    if matches!(flag.as_str(), "false" | "no" | "0") {
        return "not_encountered";
    }
    "not_recorded"
}

fn number(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

/// `distributions(rows, details)`: depth ranges, groundwater rate and metres per soil class.
pub fn distributions(rows: &[Record], det: &Map<String, Value>) -> Map<String, Value> {
    let mut depth = [0i64; DEPTH_RANGES.len()];
    for r in rows {
        let Some(d) = num(r.get("FinalDepth_m")) else {
            continue;
        };
        // A depth outside every range (negative) is not counted.
        let bucket = DEPTH_RANGES
            .iter()
            .position(|(lo, hi, _)| *lo <= d && (d < *hi || hi.is_infinite()));
        if let Some(i) = bucket {
            depth[i] += 1;
        }
    }
    let (mut enc, mut not_enc, mut not_rec) = (0i64, 0i64, 0i64);
    for r in rows {
        match groundwater_state(r) {
            "encountered" => enc += 1,
            "not_encountered" => not_enc += 1,
            _ => not_rec += 1,
        }
    }
    let known = enc + not_enc;
    let ids: Vec<String> = rows
        .iter()
        .map(|r| py::str_or_empty(r.get("BoreholeID")))
        .collect();
    let mut metres: Vec<(String, f64)> = Vec::new();
    for (bid, entry) in det {
        if !ids.contains(bid) {
            continue;
        }
        let layers = entry
            .get("layers")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for layer in layers {
            let key = py::str_or_empty(layer.get("uscs"));
            let key = if key.is_empty() {
                "?".to_string()
            } else {
                key.to_uppercase()
            };
            let add = |acc: f64| acc + number(layer.get("base")) - number(layer.get("top"));
            match metres.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => *v = add(*v),
                None => metres.push((key, add(0.0))),
            }
        }
    }
    metres.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let rate = if known > 0 {
        Value::from(py_round(enc as f64 / known as f64 * 100.0, 1))
    } else {
        Value::Null
    };
    let mut out = Map::new();
    out.insert(
        "depth_breakdown".into(),
        Value::Array(
            DEPTH_RANGES
                .iter()
                .zip(depth)
                .map(|((_, _, label), n)| json!([label, n]))
                .collect(),
        ),
    );
    out.insert(
        "groundwater_breakdown".into(),
        json!({"encountered": enc, "not_encountered": not_enc, "not_recorded": not_rec}),
    );
    out.insert("groundwater_rate_pct".into(), rate);
    out.insert(
        "strata_uscs_m".into(),
        Value::Object(
            metres
                .into_iter()
                .map(|(k, v)| (k, Value::from(py_round(v, 1))))
                .collect(),
        ),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(v: Value) -> Record {
        match v {
            Value::Object(m) => m,
            _ => Record::new(),
        }
    }

    #[test]
    fn depth_groundwater_and_strata() {
        let rows = vec![
            rec(
                json!({"BoreholeID": "BH-01", "FinalDepth_m": "20", "GroundwaterEncountered": "true"}),
            ),
            rec(
                json!({"BoreholeID": "BH-02", "FinalDepth_m": "20", "GroundwaterEncountered": "True"}),
            ),
            rec(
                json!({"BoreholeID": "BX-09", "FinalDepth_m": "20,5", "GroundwaterEncountered": "",
                       "GroundwaterDepth_m": "2.8"}),
            ),
            rec(
                json!({"BoreholeID": "BH-50", "FinalDepth_m": "55", "GroundwaterEncountered": "False",
                       "GroundwaterDepth_m": ""}),
            ),
            rec(json!({"BoreholeID": "BH-X", "FinalDepth_m": "", "GroundwaterEncountered": ""})),
        ];
        let layers = json!({"layers": [{"top": 0.0, "base": 6.0, "uscs": "CH"}, {"top": 6.0, "base": 20.0, "uscs": "sm"}]});
        let det = rec(json!({"BH-01": layers, "BH-02": layers, "BX-09": layers, "OTHER": layers}));
        let d = distributions(&rows, &det);
        assert_eq!(
            d["depth_breakdown"],
            json!([
                ["0–10 m", 0],
                ["10–20 m", 0],
                ["20–30 m", 3],
                ["30–50 m", 0],
                ["≥ 50 m", 1]
            ])
        );
        assert_eq!(
            d["groundwater_breakdown"],
            json!({"encountered": 3, "not_encountered": 1, "not_recorded": 1})
        );
        assert_eq!(d["groundwater_rate_pct"], json!(75.0));
        assert_eq!(d["strata_uscs_m"], json!({"SM": 42.0, "CH": 18.0}));
        assert_eq!(
            serde_json::to_string(&d["strata_uscs_m"]).unwrap(),
            r#"{"SM":42.0,"CH":18.0}"#
        );
    }

    #[test]
    fn no_known_groundwater_gives_no_rate() {
        let rows = vec![rec(json!({"BoreholeID": "A"}))];
        let d = distributions(&rows, &Map::new());
        assert_eq!(d["groundwater_rate_pct"], Value::Null);
        assert_eq!(d["strata_uscs_m"], json!({}));
        assert_eq!(num(Some(&json!("nan"))), None);
        assert_eq!(num(Some(&json!("inf"))), Some(f64::INFINITY));
        assert_eq!(num(Some(&json!("1,5"))), Some(1.5));
    }
}
