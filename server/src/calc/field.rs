//! Calculations of the field worksheets (general, survey, geotechnical in-situ tests,
//! geophysics) (port of `backend/app/calc_field.py`).
//!
//! Every function takes the cleaned worksheet data and returns the shared result shape of
//! [`crate::calcbase`]. Where the company's spreadsheet template differs from the engineering
//! method, the engineering method is used and a fixed note says so; a few template behaviours
//! can still be chosen with a select field.

mod general;
mod geophysics;
mod geotech;
mod survey;
#[cfg(test)]
pub(crate) mod tests;

use serde_json::{Map, Value};

use super::py;
use crate::calcbase::{float, opt, py_round, py_sum, rnd, CalcFn, CalcResult, Data};

pub use general::{coordinates, daily_report, hse_report, work_instruction, LAGGING};
pub use geophysics::{crosshole, downhole, resistivity_1d, resistivity_2d, thermal_resistivity};
pub use geotech::{
    cb_factor, cbr_field, cr_factor, fvst, lugeon, perm_constant, perm_falling, perm_rising, plt,
    pocket_penetrometer, shape_factor, spt_corrected, spt_correction, test_pit, CONDITIONS,
    DEFAULT_STICK_UP, POISSON, PRESSURE_TO_BAR, VANE_CONSTANTS,
};
pub use survey::{
    benchmark, gps_logsheet, gps_point, levelling, parse_angle, topographic, traverse,
};

/// kPa per kg/cm².
pub const KGCM2: f64 = 98.0665;
/// kPa per lb/in².
pub const PSI_KPA: f64 = 6.894757;
/// m/s² used by the field calculations.
pub const G: f64 = 9.81;

/// kPa per lb/ft² (with 30.48 cm per ft), computed in the Python order.
pub fn psf_kpa() -> f64 {
    0.45359237 * 9.80665 / 0.3048f64.powf(2.0) / 1000.0
}

/// The worksheet calculations of this module, by their Python names.
pub fn registry() -> Vec<(&'static str, CalcFn)> {
    vec![
        ("calc_field.coordinates", coordinates),
        ("calc_field.work_instruction", work_instruction),
        ("calc_field.daily_report", daily_report),
        ("calc_field.hse_report", hse_report),
        ("calc_field.gps_point", gps_point),
        ("calc_field.gps_logsheet", gps_logsheet),
        ("calc_field.topographic", topographic),
        ("calc_field.traverse", traverse),
        ("calc_field.levelling", levelling),
        ("calc_field.benchmark", benchmark),
        ("calc_field.pocket_penetrometer", pocket_penetrometer),
        ("calc_field.spt_corrected", spt_corrected),
        ("calc_field.fvst", fvst),
        ("calc_field.perm_falling", perm_falling),
        ("calc_field.perm_constant", perm_constant),
        ("calc_field.perm_rising", perm_rising),
        ("calc_field.lugeon", lugeon),
        ("calc_field.test_pit", test_pit),
        ("calc_field.cbr_field", cbr_field),
        ("calc_field.plt", plt),
        ("calc_field.resistivity_1d", resistivity_1d),
        ("calc_field.resistivity_2d", resistivity_2d),
        ("calc_field.downhole", downhole),
        ("calc_field.crosshole", crosshole),
        ("calc_field.thermal_resistivity", thermal_resistivity),
    ]
}

// Options shared with the worksheet definitions (kept here so the result tables can show
// their labels).
pub const TEST_OPTIONS: [(&str, &str); 12] = [
    ("borehole", "Borehole / SPT"),
    ("cpt", "CPT / sondir"),
    ("cptu", "CPTu"),
    ("test_pit", "Test pit"),
    ("permeability", "Permeability test"),
    ("vane", "Vane shear test"),
    ("plt", "Plate load test"),
    ("cbr", "Field CBR"),
    ("resistivity", "Resistivity"),
    ("seismic", "Downhole / crosshole seismic"),
    ("survey", "Survey"),
    ("other", "Other"),
];
pub const GROUND_OPTIONS: [(&str, &str); 7] = [
    ("dry", "Dry"),
    ("moist", "Moist"),
    ("wet", "Wet"),
    ("muddy", "Muddy"),
    ("flooded", "Flooded / waterlogged"),
    ("rocky", "Rocky"),
    ("sandy", "Sandy"),
];
pub const ACCESS_OPTIONS: [(&str, &str); 4] = [
    ("accessible", "Accessible"),
    ("limited", "Limited"),
    ("difficult", "Difficult"),
    ("none", "No access"),
];
pub const DELAY_CAUSES: [(&str, &str); 10] = [
    ("weather", "Weather (rain, lightning)"),
    ("breakdown", "Equipment breakdown"),
    ("access", "Site access / ground"),
    ("permit", "Permit or community"),
    ("utilities", "Underground utilities / obstruction"),
    ("instruction", "Waiting for instruction"),
    ("material", "Waiting for material or water"),
    ("safety", "Safety stop"),
    ("moving", "Rig moving and setting up"),
    ("other", "Other"),
];
pub const UNIT_OPTIONS: [(&str, &str); 6] = [
    ("point", "point"),
    ("test", "test"),
    ("m", "m"),
    ("line", "line"),
    ("unit", "unit"),
    ("set", "set"),
];
pub const WALL_OPTIONS: [(&str, &str); 5] = [
    ("north", "North wall"),
    ("east", "East wall"),
    ("south", "South wall"),
    ("west", "West wall"),
    ("all", "All walls"),
];

// --------------------------------------------------------------------------- helpers

type Row = Map<String, Value>;

/// `dict(options).get(key, default)`.
fn label_of(options: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    options.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// The rows of an item table (`_rows`).
fn rows<'a>(data: &'a Data, key: &str) -> CalcResult<Vec<&'a Row>> {
    py::dict_rows(data.get(key))
}

fn txt(row: &Row, key: &str) -> String {
    py::txt(row.get(key))
}

fn n(row: &Row, key: &str) -> Option<f64> {
    crate::calcbase::num(row.get(key))
}

/// A float table cell (non-finite values become null, as the Python table rounding does).
fn c(x: f64) -> Value {
    Value::from(x)
}

/// An optional float table cell.
fn co(x: Option<f64>) -> Value {
    x.map_or(Value::Null, Value::from)
}

/// `rnd(x, digits)` as a value.
fn r(x: Option<f64>, digits: i32) -> Value {
    opt(rnd(x, digits))
}

/// `round(x, digits)` as a value (a float, also when not finite).
fn rd(x: f64, digits: i32) -> Value {
    float(py_round(x, digits))
}

/// `_fx`: fixed decimals as text, so the result table does not round coordinates and levels.
fn fx(x: Option<f64>, digits: usize) -> Value {
    x.map_or(Value::Null, |v| Value::String(py::fixed(v, digits)))
}

/// `_mean`.
fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(py_sum(values) / values.len() as f64)
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}

fn pts(points: &[(f64, f64)]) -> Vec<(Option<f64>, Option<f64>)> {
    points.iter().map(|&(x, y)| (Some(x), Some(y))).collect()
}

/// An insertion-ordered map with string keys (a Python dict).
#[derive(Debug, Default)]
struct Ordered<T> {
    items: Vec<(String, T)>,
}

impl<T> Ordered<T> {
    fn entry(&mut self, key: &str, default: impl FnOnce() -> T) -> &mut T {
        let i = match self.items.iter().position(|(k, _)| k == key) {
            Some(i) => i,
            None => {
                self.items.push((key.to_string(), default()));
                self.items.len() - 1
            }
        };
        &mut self.items[i].1
    }
}
