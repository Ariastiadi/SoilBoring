//! Worksheet calculations, one module per Python calculation module. Each module exposes
//! `registry()` with its calculations under their Python qualified names.

pub mod cpt;
pub mod field;
pub mod py;
pub mod qc;

pub use crate::calcbase::CalcFn;
