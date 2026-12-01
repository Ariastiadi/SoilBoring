//! Worksheets: the forms a field crew or laboratory fills in for each kind of test, with their
//! calculation, the standards they follow and an example data set (port of `sheets.py`).
//!
//! The catalogue is `server/data/sheets.json` (exported from `sheets_field.py`, `sheets_qc.py`,
//! `sheets_lab.py`, `sheets_lab_ext.py`). Calculations are dispatched by name through
//! [`crate::calc::registry`].

use std::sync::OnceLock;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::calc::{self, CalcFn};
use crate::calcbase::{CalcError, Data};
use crate::fields::F;

const SHEETS_JSON: &str = include_str!("../data/sheets.json");

#[derive(Debug, Clone, Deserialize)]
pub struct Sheet {
    pub key: String,
    /// "field", "lab", or "page" (a catalogue entry served by another page of the app).
    pub kind: String,
    pub group: String,
    /// Document number such as "03.02".
    pub code: String,
    pub label: String,
    #[serde(default)]
    pub fields: Vec<F>,
    /// Python qualified name of the calculation (e.g. "calc_field.coordinates").
    #[serde(default)]
    pub calc: Option<String>,
    /// Laboratory calculations whose `lab` values are filtered by the result fields.
    #[serde(default)]
    pub bounded: bool,
    #[serde(default)]
    pub standards: Vec<Value>,
    #[serde(default)]
    pub example: Value,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub link: String,
}

impl Sheet {
    /// The registered calculation of this worksheet, if any.
    pub fn calc_fn(&self) -> Option<CalcFn> {
        self.calc.as_deref().and_then(calc::lookup)
    }
}

#[derive(Debug, Deserialize)]
struct Catalog {
    field_groups: Vec<Value>,
    sheets: Vec<Sheet>,
    lab_results: IndexMap<String, Vec<F>>,
}

fn catalog_data() -> &'static Catalog {
    static DATA: OnceLock<Catalog> = OnceLock::new();
    // The file is part of the build; a broken file is a build error caught by the tests.
    DATA.get_or_init(|| serde_json::from_str(SHEETS_JSON).expect("server/data/sheets.json is valid"))
}

/// `FIELD_GROUPS`: `[value, label, document group code]`.
pub fn field_groups() -> &'static [Value] {
    &catalog_data().field_groups
}

/// `LAB_RESULTS`: the result fields of each laboratory test type.
pub fn lab_results() -> &'static IndexMap<String, Vec<F>> {
    &catalog_data().lab_results
}

pub fn get(kind: &str, key: &str) -> Option<&'static Sheet> {
    // Later registrations of the same (kind, key) win, like the Python registry dict.
    catalog_data().sheets.iter().rev().find(|s| s.kind == kind && s.key == key)
}

pub fn all_sheets(kind: Option<&str>) -> Vec<&'static Sheet> {
    catalog_data().sheets.iter().filter(|s| kind.is_none_or(|k| s.kind == k)).collect()
}

/// Runs the worksheet calculation; `None` when the worksheet has none or there is no data.
pub fn calculate(kind: &str, key: &str, data: &Data) -> Result<Option<Value>, CalcError> {
    let Some(sheet) = get(kind, key) else { return Ok(None) };
    let Some(run) = sheet.calc_fn() else { return Ok(None) };
    if data.is_empty() {
        return Ok(None);
    }
    let mut out = run(data).map_err(|e| if e.0.is_empty() { CalcError::new("The data cannot be calculated") } else { e })?;
    if sheet.bounded {
        bound_lab_values(key, &mut out);
    }
    Ok(Some(out))
}

/// Keeps only calculated lab values the result fields accept (`sheets_lab._bounded`), so the
/// record can be saved again.
fn bound_lab_values(key: &str, out: &mut Value) {
    let Some(Value::Object(lab)) = out.get("lab") else { return };
    let spec: IndexMap<&str, &F> =
        lab_results().get(key).map(|fs| fs.iter().map(|f| (f.name.as_str(), f)).collect()).unwrap_or_default();
    let mut kept = Map::new();
    for (name, value) in lab {
        let Some(f) = spec.get(name.as_str()) else { continue };
        if f.kind == "number" {
            let number = match value {
                Value::Number(n) => n.as_f64(),
                Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                _ => None,
            };
            if let Some(x) = number {
                if f.min.is_some_and(|m| x < m) || f.max.is_some_and(|m| x > m) {
                    continue;
                }
            }
        }
        if f.kind == "select" {
            let allowed = f.options.iter().flatten().any(|o| o.as_array().and_then(|a| a.first()) == Some(value));
            if !allowed {
                continue;
            }
        }
        kept.insert(name.clone(), value.clone());
    }
    if let Value::Object(map) = out {
        map.insert("lab".into(), Value::Object(kept));
    }
}

/// Worksheet list for the browser: code, name, standards, example, whether it calculates.
pub fn catalog() -> Vec<Value> {
    all_sheets(None)
        .into_iter()
        .map(|s| {
            json!({
                "key": s.key, "kind": s.kind, "group": s.group, "code": s.code, "label": s.label,
                "standards": s.standards, "example": s.example, "calc": s.calc_fn().is_some(),
                "help": s.help, "link": s.link,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_loads() {
        let all = all_sheets(None);
        assert!(all.len() >= 50);
        assert!(get("field", "coordinates").is_some_and(|s| s.calc.as_deref() == Some("calc_field.coordinates")));
        assert!(get("lab", "atterberg").is_some_and(|s| s.bounded));
        assert!(lab_results().contains_key("atterberg"));
        // Without a registered calculation a worksheet calculates nothing (it still saves).
        if calc::lookup("calc_field.coordinates").is_none() {
            let data: Data = serde_json::from_value(json!({"points": [1]})).unwrap();
            assert_eq!(calculate("field", "coordinates", &data).unwrap(), None);
        }
        assert_eq!(catalog().len(), all.len());
    }

    #[test]
    fn lab_values_are_bounded() {
        let mut out = json!({"lab": {"ll": 55.0, "pl": -5.0, "unknown": 1}});
        bound_lab_values("atterberg", &mut out);
        assert_eq!(out["lab"].get("unknown"), None);
        assert_eq!(out["lab"]["ll"], json!(55.0));
    }
}
