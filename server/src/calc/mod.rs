//! Worksheet calculations, one module per Python calculation module.

pub mod lab;
pub mod lab_ext;

use crate::calcbase::{CalcResult, Data};
use serde_json::Value;

/// A worksheet calculation: cleaned form data in, result object out.
pub type CalcFn = fn(&Data) -> CalcResult<Value>;
