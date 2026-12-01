//! SoilBoring server library. One module per area; the calculation modules are pure functions
//! over JSON input that return the shared result shape of [`calcbase`].

pub mod calc;
pub mod calcbase;
pub mod eng;
pub mod geo;
pub mod seismic;
