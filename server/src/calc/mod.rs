//! Worksheet calculations, dispatched by the Python qualified name stored in
//! `server/data/sheets.json` (e.g. `"calc_field.coordinates"`).
//!
//! Each calculation module exposes `pub fn registry() -> Vec<(&'static str, CalcFn)>`. Adding a
//! module is two lines: `pub mod <name>;` below and `<name>::registry,` in [`SOURCES`]. A name a
//! worksheet uses but no module registers behaves like a worksheet without a calculation: the
//! worksheet still saves, the preview answers "This worksheet has no calculation".
//!
//! Besides the worksheet names, `records` looks up `"cpt_calc.interpret"` (CPT records) here.

use std::collections::HashMap;
use std::sync::OnceLock;

pub use crate::calcbase::CalcFn;

pub mod cpt; // cpt_calc.py (also "cpt_calc.interpret" for CPT records)
pub mod field; // calc_field.py
pub mod lab; // calc_lab.py (bound_lab: sheets_lab._bounded)
pub mod lab_ext; // calc_lab_ext.py
pub mod py; // Python numeric helpers shared by the calculation modules
pub mod qc; // calc_qc.py

/// A calculation module's `registry` function.
pub type CalcSource = fn() -> Vec<(&'static str, CalcFn)>;

/// The registries of the calculation modules.
const SOURCES: &[CalcSource] = &[
    field::registry,
    qc::registry,
    cpt::registry,
    lab::registry,
    lab_ext::registry,
    crate::eng::registry,
];

/// Every registered calculation by qualified name.
pub fn registry() -> &'static HashMap<&'static str, CalcFn> {
    static REGISTRY: OnceLock<HashMap<&'static str, CalcFn>> = OnceLock::new();
    REGISTRY.get_or_init(|| SOURCES.iter().flat_map(|source| source()).collect())
}

/// The calculation registered under `name`.
pub fn lookup(name: &str) -> Option<CalcFn> {
    registry().get(name).copied()
}
