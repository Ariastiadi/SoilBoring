//! Engineering analyses: shallow and pile foundations, settlement and liquefaction
//! ([`engineering`]), retaining walls ([`wall`]) and slope stability ([`slope`]).
//!
//! Entry points the analysis runner calls (Python name -> Rust):
//! - `engineering.bearing_capacity_shallow` -> [`engineering::bearing_capacity_shallow`]
//! - `engineering.pile_capacity_decourt` -> [`engineering::pile_capacity_decourt`]
//! - `engineering.pile_capacity_profile` -> [`engineering::pile_capacity_profile`]
//! - `engineering.consolidation_settlement` -> [`engineering::consolidation_settlement`]
//! - `engineering.liquefaction_spt` -> [`engineering::liquefaction_spt`]
//! - `eng_wall.analyse` -> [`wall::analyse`]
//! - `eng_slope.analyse` -> [`slope::analyse`]

pub mod engineering;
pub mod slope;
mod util;
pub mod wall;

pub use crate::calcbase::CalcFn;

/// The analyses that take the form inputs as they are, by their Python qualified names.
pub fn registry() -> Vec<(&'static str, CalcFn)> {
    vec![
        ("eng_wall.analyse", wall::analyse),
        ("eng_slope.analyse", slope::analyse),
    ]
}
