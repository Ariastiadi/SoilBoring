//! Depth-by-depth data for each borehole: strata, SPT tests, samples, core runs and photos
//! (port of `details.py`).
//!
//! The daily log (`reports.csv`) keeps one summary row per borehole. Everything recorded per
//! depth lives here, keyed by the exact BoreholeID of that row:
//!
//! * `details.json`: `{BoreholeID: {"layers", "spt", "samples", "core", "photos", "updated_at",
//!   "updated_by"}}`, written like `json.dumps(..., ensure_ascii=False, separators=(",", ":"),
//!   sort_keys=True)`;
//! * `photo-<id>.b64`: one document per photo (`{"type": ..., "data": <base64>}`).

use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::calcbase::{fmt_g, parse_py_float, py_round};
use crate::error::{AppError, AppResult};
use crate::models::{check_literal, check_str, is_control, PydErrors};
use crate::records::Record;
use crate::{docstore, py, pyjson, secrets};

pub const DOC: &str = "details.json";
pub const MAX_DEPTH_M: f64 = 1000.0;
pub const MAX_ROWS: usize = 300;
pub const MAX_PHOTOS: usize = 30;
pub const MAX_PHOTO_BYTES: usize = 2_000_000;
pub const PHOTO_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

/// AGS4 SAMP_TYPE codes offered in the app (standard ABBR list).
pub const SAMPLE_TYPES: [(&str, &str); 9] = [
    ("U", "Undisturbed sample - open drive"),
    ("UT", "Thin wall open drive tube sampler"),
    ("TW", "Thin walled push in sample"),
    ("P", "Piston sample"),
    ("D", "Small disturbed sample"),
    ("B", "Bulk disturbed sample"),
    ("SPTLS", "Standard penetration test liner sample"),
    ("C", "Core sample"),
    ("W", "Water sample"),
];

pub fn is_sample_type(code: &str) -> bool {
    SAMPLE_TYPES.iter().any(|(c, _)| *c == code)
}

/// `_text`: `str(value or "")` without control characters, stripped, at most `limit` characters.
fn text(value: Option<&Value>, limit: usize) -> Result<String, String> {
    let raw = py::str_or_empty(value);
    let cleaned: String = raw.chars().filter(|c| !is_control(*c)).collect();
    let out = py::strip(&cleaned).to_string();
    if py::len(&out) > limit {
        return Err(format!("must be at most {limit} characters"));
    }
    Ok(out)
}

/// `ascii_ref`: a sample reference as it appears in AGS4 (ASCII, compared without case).
pub fn ascii_ref(value: &str) -> String {
    let folded: String = value.nfkd().filter(char::is_ascii).collect();
    py::strip(&folded).to_uppercase()
}

// --------------------------------------------------------------------------- field checks

/// A number in a pydantic message: `0`, `1000`, `0.5`.
fn bound_text(x: f64) -> String {
    py::float_repr(x).trim_end_matches(".0").to_string()
}

#[derive(Clone, Copy)]
enum Lower {
    Ge(f64),
    Gt(f64),
}

/// A model under validation: one JSON object and its location.
struct Obj<'a> {
    loc: Vec<Value>,
    obj: &'a Map<String, Value>,
    errs: &'a mut PydErrors,
    ok: bool,
}

impl<'a> Obj<'a> {
    fn new(loc: Vec<Value>, obj: &'a Map<String, Value>, errs: &'a mut PydErrors) -> Self {
        Obj {
            loc,
            obj,
            errs,
            ok: true,
        }
    }

    fn at(&self, name: &str) -> Vec<Value> {
        let mut loc = self.loc.clone();
        loc.push(json!(name));
        loc
    }

    fn fail(&mut self) {
        self.ok = false;
    }

    fn missing(&mut self, name: &str) {
        let loc = self.at(name);
        let input = Value::Object(self.obj.clone());
        self.errs.missing(loc, &input);
        self.fail();
    }

    fn value_error(&mut self, name: &str, text: &str, input: &Value) {
        let loc = self.at(name);
        self.errs.value_error(loc, text, input);
        self.fail();
    }

    /// A `float` field (`allow_inf_nan=False`) with bounds; `cm` rounds to the centimetre.
    /// Outer `None`: invalid; inner `None`: null/absent for an optional field.
    fn float(
        &mut self,
        name: &str,
        required: bool,
        lower: Lower,
        le: f64,
        cm: bool,
    ) -> Option<Option<f64>> {
        let value = match self.obj.get(name) {
            None if required => {
                self.missing(name);
                return None;
            }
            None | Some(Value::Null) if !required => return Some(None),
            None => return None,
            Some(v) => v.clone(),
        };
        let loc = self.at(name);
        let parsed = match &value {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => match parse_py_float(s) {
                Some(x) => Some(x),
                None => {
                    self.errs.push(
                        loc,
                        "float_parsing",
                        "Input should be a valid number, unable to parse string as a number".into(),
                        &value,
                        None,
                    );
                    self.fail();
                    return None;
                }
            },
            _ => None,
        };
        let Some(x) = parsed else {
            self.errs.push(
                loc,
                "float_type",
                "Input should be a valid number".into(),
                &value,
                None,
            );
            self.fail();
            return None;
        };
        if !x.is_finite() {
            self.errs.push(
                loc,
                "finite_number",
                "Input should be a finite number".into(),
                &value,
                None,
            );
            self.fail();
            return None;
        }
        let low_fail = match lower {
            Lower::Ge(g) if x < g => Some((
                "greater_than_equal",
                format!("Input should be greater than or equal to {}", bound_text(g)),
                json!({"ge": g}),
            )),
            Lower::Gt(g) if x <= g => Some((
                "greater_than",
                format!("Input should be greater than {}", bound_text(g)),
                json!({"gt": g}),
            )),
            _ => None,
        };
        if let Some((kind, msg, ctx)) = low_fail {
            self.errs.push(loc, kind, msg, &value, Some(ctx));
            self.fail();
            return None;
        }
        if x > le {
            self.errs.push(
                loc,
                "less_than_equal",
                format!("Input should be less than or equal to {}", bound_text(le)),
                &value,
                Some(json!({"le": le})),
            );
            self.fail();
            return None;
        }
        Some(Some(if cm { py_round(x, 2) } else { x }))
    }

    /// An `int` field with `ge`/`le` bounds.
    fn int(&mut self, name: &str, required: bool, ge: i64, le: i64) -> Option<Option<i64>> {
        let value = match self.obj.get(name) {
            None if required => {
                self.missing(name);
                return None;
            }
            None | Some(Value::Null) if !required => return Some(None),
            None => return None,
            Some(v) => v.clone(),
        };
        let loc = self.at(name);
        let parsed = match &value {
            Value::Number(n) => match n.as_i64() {
                Some(i) => Ok(i),
                None => {
                    let x = n.as_f64().unwrap_or(f64::NAN);
                    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9.2e18 {
                        Ok(x as i64)
                    } else {
                        Err((
                            "int_from_float",
                            "Input should be a valid integer, got a number with a fractional part",
                        ))
                    }
                }
            },
            Value::Bool(b) => Ok(i64::from(*b)),
            Value::String(s) => {
                let t = py::strip(s);
                match t.parse::<i64>() {
                    Ok(i) => Ok(i),
                    Err(_) => match t.parse::<f64>() {
                        Ok(x) if x.is_finite() && x.fract() == 0.0 && t.contains('.') => {
                            Ok(x as i64)
                        }
                        _ => Err((
                            "int_parsing",
                            "Input should be a valid integer, unable to parse string as an integer",
                        )),
                    },
                }
            }
            _ => Err(("int_type", "Input should be a valid integer")),
        };
        let i = match parsed {
            Ok(i) => i,
            Err((kind, msg)) => {
                self.errs.push(loc, kind, msg.into(), &value, None);
                self.fail();
                return None;
            }
        };
        if i < ge {
            self.errs.push(
                loc,
                "greater_than_equal",
                format!("Input should be greater than or equal to {ge}"),
                &value,
                Some(json!({"ge": ge})),
            );
            self.fail();
            return None;
        }
        if i > le {
            self.errs.push(
                loc,
                "less_than_equal",
                format!("Input should be less than or equal to {le}"),
                &value,
                Some(json!({"le": le})),
            );
            self.fail();
            return None;
        }
        Some(Some(i))
    }

    /// A text field run through `_text` (any value is turned into text first); default "".
    fn text(&mut self, name: &str, limit: usize) -> String {
        let Some(value) = self.obj.get(name).cloned() else {
            return String::new();
        };
        match text(Some(&value), limit) {
            Ok(t) => t,
            Err(e) => {
                self.value_error(name, &e, &value);
                String::new()
            }
        }
    }

    /// A model-level check failed (`loc` is the row itself).
    fn model_error(&mut self, message: &str) {
        let input = Value::Object(self.obj.clone());
        self.errs.value_error(self.loc.clone(), message, &input);
        self.fail();
    }
}

// --------------------------------------------------------------------------- models

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub top: f64,
    pub base: f64,
    pub uscs: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SptTest {
    pub depth: f64,
    pub seat: i64,
    pub inc1: i64,
    pub inc2: Option<i64>,
    pub penetration_mm: Option<i64>,
    pub remarks: String,
}

impl SptTest {
    /// N = blows of the two test increments.
    pub fn n(&self) -> i64 {
        self.inc1 + self.inc2.unwrap_or(0)
    }

    pub fn refusal(&self) -> bool {
        self.penetration_mm.is_some_and(|p| p < 300)
    }

    pub fn reported(&self) -> String {
        match self.penetration_mm {
            Some(p) if self.refusal() => format!("{}/{p}mm", self.n()),
            _ => format!("N={}", self.n()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub top: f64,
    pub base: Option<f64>,
    pub kind: String,
    pub reference: String,
    pub remarks: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoreRun {
    pub top: f64,
    pub base: f64,
    pub tcr: Option<f64>,
    pub scr: Option<f64>,
    pub rqd: Option<f64>,
    pub remarks: String,
}

/// What the client sends (`DetailsIn`); photos are managed through their own endpoints.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetailsIn {
    /// `updated_at` of the version the user started from; a newer save by someone else → 409.
    pub expected_updated_at: Option<String>,
    pub layers: Vec<Layer>,
    pub spt: Vec<SptTest>,
    pub samples: Vec<Sample>,
    pub core: Vec<CoreRun>,
}

fn opt_f(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |v| json!(v))
}

fn opt_i(x: Option<i64>) -> Value {
    x.map_or(Value::Null, |v| json!(v))
}

impl Layer {
    fn dump(&self) -> Value {
        json!({"top": self.top, "base": self.base, "uscs": self.uscs, "description": self.description})
    }
}

impl SptTest {
    fn dump(&self) -> Value {
        json!({"depth": self.depth, "seat": self.seat, "inc1": self.inc1, "inc2": opt_i(self.inc2),
               "penetration_mm": opt_i(self.penetration_mm), "remarks": self.remarks})
    }
}

impl Sample {
    fn dump(&self) -> Value {
        json!({"top": self.top, "base": opt_f(self.base), "type": self.kind, "ref": self.reference,
               "remarks": self.remarks})
    }
}

impl CoreRun {
    fn dump(&self) -> Value {
        json!({"top": self.top, "base": self.base, "tcr": opt_f(self.tcr), "scr": opt_f(self.scr),
               "rqd": opt_f(self.rqd), "remarks": self.remarks})
    }
}

impl DetailsIn {
    /// `model_dump(exclude={"expected_updated_at"})`.
    pub fn dump(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert(
            "layers".into(),
            Value::Array(self.layers.iter().map(Layer::dump).collect()),
        );
        out.insert(
            "spt".into(),
            Value::Array(self.spt.iter().map(SptTest::dump).collect()),
        );
        out.insert(
            "samples".into(),
            Value::Array(self.samples.iter().map(Sample::dump).collect()),
        );
        out.insert(
            "core".into(),
            Value::Array(self.core.iter().map(CoreRun::dump).collect()),
        );
        out
    }
}

fn layer(o: &mut Obj) -> Option<Layer> {
    let top = o.float("top", true, Lower::Ge(0.0), MAX_DEPTH_M, true);
    let base = o.float("base", true, Lower::Gt(0.0), MAX_DEPTH_M, true);
    let uscs = o.text("uscs", 20).to_uppercase();
    let description = o.text("description", 1000);
    let (Some(Some(top)), Some(Some(base))) = (top, base) else {
        return None;
    };
    if !o.ok {
        return None;
    }
    if base <= top {
        o.model_error("layer base must be deeper than its top");
        return None;
    }
    Some(Layer {
        top,
        base,
        uscs,
        description,
    })
}

fn spt(o: &mut Obj) -> Option<SptTest> {
    let depth = o.float("depth", true, Lower::Ge(0.0), MAX_DEPTH_M, true);
    let seat = o.int("seat", true, 0, 200);
    let inc1 = o.int("inc1", true, 0, 200);
    let inc2 = o.int("inc2", false, 0, 200);
    let penetration_mm = o.int("penetration_mm", false, 1, 300);
    let remarks = o.text("remarks", 300);
    if !o.ok {
        return None;
    }
    Some(SptTest {
        depth: depth??,
        seat: seat??,
        inc1: inc1??,
        inc2: inc2?,
        penetration_mm: penetration_mm?,
        remarks,
    })
}

fn sample(o: &mut Obj) -> Option<Sample> {
    let top = o.float("top", true, Lower::Ge(0.0), MAX_DEPTH_M, true);
    let base = o.float("base", false, Lower::Gt(0.0), MAX_DEPTH_M, true);
    let kind = match o.obj.get("type").cloned() {
        None => {
            o.missing("type");
            String::new()
        }
        Some(value) => {
            let code = py::strip(&py::str_or_empty(Some(&value))).to_uppercase();
            if !is_sample_type(&code) {
                let names: Vec<&str> = SAMPLE_TYPES.iter().map(|(c, _)| *c).collect();
                o.value_error(
                    "type",
                    &format!("sample type must be one of {}", names.join(", ")),
                    &value,
                );
            }
            code
        }
    };
    let reference = o.text("ref", 20);
    let remarks = o.text("remarks", 300);
    if !o.ok {
        return None;
    }
    let (top, base) = (top??, base?);
    if base.is_some_and(|b| b <= top) {
        o.model_error("sample base must be deeper than its top");
        return None;
    }
    Some(Sample {
        top,
        base,
        kind,
        reference,
        remarks,
    })
}

fn core_run(o: &mut Obj) -> Option<CoreRun> {
    let top = o.float("top", true, Lower::Ge(0.0), MAX_DEPTH_M, true);
    let base = o.float("base", true, Lower::Gt(0.0), MAX_DEPTH_M, true);
    let tcr = o.float("tcr", false, Lower::Ge(0.0), 100.0, false);
    let scr = o.float("scr", false, Lower::Ge(0.0), 100.0, false);
    let rqd = o.float("rqd", false, Lower::Ge(0.0), 100.0, false);
    let remarks = o.text("remarks", 300);
    if !o.ok {
        return None;
    }
    let (top, base, tcr, scr, rqd) = (top??, base??, tcr?, scr?, rqd?);
    if base <= top {
        o.model_error("core run base must be deeper than its top");
        return None;
    }
    if let (Some(t), Some(s)) = (tcr, scr) {
        if s > t {
            o.model_error("SCR cannot be more than TCR");
            return None;
        }
    }
    if let (Some(s), Some(r)) = (scr, rqd) {
        if r > s {
            o.model_error("RQD cannot be more than SCR");
            return None;
        }
    }
    Some(CoreRun {
        top,
        base,
        tcr,
        scr,
        rqd,
        remarks,
    })
}

/// A `List[Model]` field with at most `MAX_ROWS` items.
fn rows<T>(
    obj: &Map<String, Value>,
    name: &str,
    class: &str,
    errs: &mut PydErrors,
    each: fn(&mut Obj) -> Option<T>,
) -> Vec<T> {
    let Some(value) = obj.get(name) else {
        return Vec::new();
    };
    let Value::Array(items) = value else {
        errs.push(
            vec![json!(name)],
            "list_type",
            "Input should be a valid list".into(),
            value,
            None,
        );
        return Vec::new();
    };
    if items.len() > MAX_ROWS {
        errs.push(
            vec![json!(name)],
            "too_long",
            format!(
                "List should have at most {MAX_ROWS} items after validation, not {}",
                items.len()
            ),
            value,
            Some(
                json!({"field_type": "List", "max_length": MAX_ROWS, "actual_length": items.len()}),
            ),
        );
        return Vec::new();
    }
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let loc = vec![json!(name), json!(i)];
        match item {
            Value::Object(row) => {
                let mut o = Obj::new(loc, row, errs);
                if let Some(x) = each(&mut o) {
                    out.push(x);
                }
            }
            _ => errs.push(
                loc,
                "model_type",
                format!("Input should be a valid dictionary or instance of {class}"),
                item,
                Some(json!({"class_name": class})),
            ),
        }
    }
    out
}

fn no_overlap(spans: &[(f64, f64)], what: &str) -> Result<(), String> {
    let mut ordered = spans.to_vec();
    ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    for pair in ordered.windows(2) {
        let (before, after) = (pair[0], pair[1]);
        if after.0 < before.1 - 1e-9 {
            return Err(format!(
                "{what} {}-{} m and {}-{} m overlap",
                fmt_g(before.0),
                fmt_g(before.1),
                fmt_g(after.0),
                fmt_g(after.1)
            ));
        }
    }
    Ok(())
}

fn consistent(d: &mut DetailsIn) -> Result<(), String> {
    let layer_spans: Vec<(f64, f64)> = d.layers.iter().map(|l| (l.top, l.base)).collect();
    no_overlap(&layer_spans, "Layers")?;
    let core_spans: Vec<(f64, f64)> = d.core.iter().map(|c| (c.top, c.base)).collect();
    no_overlap(&core_spans, "Core runs")?;
    let depths: Vec<f64> = d.spt.iter().map(|t| py_round(t.depth, 3)).collect();
    for (i, a) in depths.iter().enumerate() {
        if depths[..i].contains(a) {
            return Err("Two SPT tests have the same depth".into());
        }
    }
    let refs: Vec<String> = d
        .samples
        .iter()
        .filter(|s| !s.reference.is_empty())
        .map(|s| ascii_ref(&s.reference))
        .collect();
    if d.samples
        .iter()
        .any(|s| !s.reference.is_empty() && ascii_ref(&s.reference).is_empty())
    {
        return Err("Sample references need letters or digits (A-Z, 0-9)".into());
    }
    for (i, r) in refs.iter().enumerate() {
        if refs[..i].contains(r) {
            return Err("Two samples have the same reference".into());
        }
    }
    let cmp = |a: f64, b: f64| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    d.layers.sort_by(|a, b| cmp(a.top, b.top));
    d.spt.sort_by(|a, b| cmp(a.depth, b.depth));
    d.samples
        .sort_by(|a, b| cmp(a.top, b.top).then_with(|| a.reference.cmp(&b.reference)));
    d.core.sort_by(|a, b| cmp(a.top, b.top));
    Ok(())
}

/// `DetailsIn.model_validate(data)`: the checked and sorted depth data, or pydantic's errors.
pub fn details_in(data: &Map<String, Value>) -> Result<DetailsIn, PydErrors> {
    let mut errs = PydErrors::default();
    let expected_updated_at = match data.get("expected_updated_at") {
        None | Some(Value::Null) => None,
        Some(v) => check_str(&mut errs, vec![json!("expected_updated_at")], v, 0, 40),
    };
    let mut d = DetailsIn {
        expected_updated_at,
        layers: rows(data, "layers", "Layer", &mut errs, layer),
        spt: rows(data, "spt", "SPTTest", &mut errs, spt),
        samples: rows(data, "samples", "Sample", &mut errs, sample),
        core: rows(data, "core", "CoreRun", &mut errs, core_run),
    };
    if !errs.is_empty() {
        return Err(errs);
    }
    if let Err(message) = consistent(&mut d) {
        errs.value_error(Vec::new(), &message, &Value::Object(data.clone()));
        return Err(errs);
    }
    Ok(d)
}

// --------------------------------------------------------------------------- storage

fn load_all() -> AppResult<Map<String, Value>> {
    let Some(text) = docstore::read_text(DOC)? else {
        return Ok(Map::new());
    };
    if text.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Ok(Map::new()),
    }
}

/// `value` with every object's keys sorted (`sort_keys=True`).
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sorted(&map[k])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn save_all(data: &Map<String, Value>) -> AppResult<()> {
    let text = pyjson::compact(&sorted(&Value::Object(data.clone())));
    docstore::write_text(DOC, &text, false)?;
    Ok(())
}

fn empty() -> Record {
    let mut out = Record::new();
    for key in ["layers", "spt", "samples", "core", "photos"] {
        out.insert(key.into(), json!([]));
    }
    out
}

/// An integer as `SPTTest` reads a stored value (ints, whole floats, numeric text, bools).
fn stored_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|x| x.is_finite() && x.fract() == 0.0)
                .map(|x| x as i64)
        }),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => py::strip(s).parse().ok(),
        _ => None,
    }
}

/// `_public`: the stored entry with every list present and each SPT test's N and result.
fn public(entry: &Value) -> AppResult<Record> {
    let mut out = empty();
    if let Value::Object(map) = entry {
        for (k, v) in map {
            if out.contains_key(k) || k == "updated_at" || k == "updated_by" {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if let Some(Value::Array(tests)) = out.get_mut("spt") {
        for test in tests.iter_mut() {
            let Value::Object(t) = test else {
                return Err(AppError::Internal("details.json: invalid SPT test".into()));
            };
            // Optional ints: Ok(None) for null/absent, Err for a value that is not an int.
            let optional = |v: Option<&Value>| match v {
                None | Some(Value::Null) => Ok(None),
                other => stored_int(other).map(Some).ok_or(()),
            };
            let (Some(inc1), Ok(inc2), Ok(pen)) = (
                stored_int(t.get("inc1")),
                optional(t.get("inc2")),
                optional(t.get("penetration_mm")),
            ) else {
                return Err(AppError::Internal("details.json: invalid SPT test".into()));
            };
            let parsed = SptTest {
                depth: 0.0,
                seat: 0,
                inc1,
                inc2,
                penetration_mm: pen,
                remarks: String::new(),
            };
            t.insert("n".into(), json!(parsed.n()));
            t.insert("reported".into(), json!(parsed.reported()));
        }
    }
    Ok(out)
}

/// The public depth data of one borehole (empty lists when there is none).
pub fn get_details(borehole_id: &str) -> AppResult<Record> {
    public(load_all()?.get(borehole_id).unwrap_or(&json!({})))
}

/// Every borehole's public depth data.
pub fn all_details() -> AppResult<Record> {
    load_all()?
        .iter()
        .map(|(k, v)| Ok((k.clone(), Value::Object(public(v)?))))
        .collect()
}

/// Replaces the depth data of one borehole: `(before, after)` for the activity log.
/// Someone else's newer save is `AppError::Conflict` (`ConflictError`).
pub fn save_details(
    borehole_id: &str,
    details: &DetailsIn,
    user_email: &str,
) -> AppResult<(Record, Record)> {
    docstore::with_lock(DOC, || {
        let mut data = load_all()?;
        let current = match data.get(borehole_id) {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        if let Some(expected) = &details.expected_updated_at {
            let stamp = current.get("updated_at");
            let differs = match stamp {
                Some(Value::String(s)) => s != expected,
                Some(v) if py::truthy(v) => true,
                _ => !expected.is_empty(),
            };
            if differs {
                let who = py::str_or_empty(current.get("updated_by"));
                let who = if who.is_empty() {
                    "Someone".to_string()
                } else {
                    who
                };
                let at = current
                    .get("updated_at")
                    .map_or("None".to_string(), py::str_of);
                return Err(AppError::Conflict(format!(
                    "{who} saved this borehole at {at}; reload to see their changes before saving"
                )));
            }
        }
        let before = public(&Value::Object(current.clone()))?;
        let mut entry = current;
        for (k, v) in details.dump() {
            entry.insert(k, v);
        }
        if !entry.contains_key("photos") {
            entry.insert("photos".into(), json!([]));
        }
        // Microseconds: two saves within one second must still differ (edit conflict check).
        entry.insert("updated_at".into(), json!(py::utc_now_iso()));
        entry.insert("updated_by".into(), json!(user_email));
        data.insert(borehole_id.to_string(), Value::Object(entry.clone()));
        save_all(&data)?;
        Ok((before, public(&Value::Object(entry))?))
    })
}

/// Removes the depth data and photos of a deleted borehole.
pub fn delete_details(borehole_id: &str) -> AppResult<()> {
    let entry = docstore::with_lock(DOC, || -> AppResult<Option<Value>> {
        let mut data = load_all()?;
        let entry = data.remove(borehole_id);
        if entry.is_some() {
            save_all(&data)?;
        }
        Ok(entry)
    })?;
    let Some(entry) = entry else {
        return Ok(());
    };
    if let Some(Value::Array(photos)) = entry.get("photos") {
        for photo in photos {
            let id = photo.get("id").map(py::str_of).unwrap_or_default();
            if let Some(doc) = photo_doc(&id) {
                docstore::delete(&doc)?;
            }
        }
    }
    Ok(())
}

// --------------------------------------------------------------------------- photos

fn is_photo_id(id: &str) -> bool {
    id.len() == 24
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The document of a photo (`None` for an invalid ID).
fn photo_doc(photo_id: &str) -> Option<String> {
    is_photo_id(photo_id).then(|| format!("photo-{photo_id}.b64"))
}

/// An uploaded photo (`PhotoIn`, or `PhotoUpload` with `borehole_id`).
#[derive(Debug, Clone)]
pub struct PhotoIn {
    pub content_type: String,
    pub data_base64: String,
    pub caption: String,
    pub depth: Option<f64>,
    pub borehole_id: String,
}

/// The largest accepted base64 text.
pub const MAX_PHOTO_CHARS: usize = MAX_PHOTO_BYTES * 4 / 3 + 16;

/// `PhotoUpload.model_validate(data)`.
pub fn photo_upload(data: &Map<String, Value>) -> Result<PhotoIn, PydErrors> {
    let mut errs = PydErrors::default();
    let whole = Value::Object(data.clone());
    let content_type = match data.get("content_type") {
        None => {
            errs.missing(vec![json!("content_type")], &whole);
            None
        }
        Some(v) => check_literal(&mut errs, vec![json!("content_type")], v, &PHOTO_TYPES),
    };
    let data_base64 = match data.get("data_base64") {
        None => {
            errs.missing(vec![json!("data_base64")], &whole);
            None
        }
        Some(v) => check_str(&mut errs, vec![json!("data_base64")], v, 8, MAX_PHOTO_CHARS),
    };
    let (caption, depth) = {
        let mut o = Obj::new(Vec::new(), data, &mut errs);
        let caption = o.text("caption", 200);
        let depth = o.float("depth", false, Lower::Ge(0.0), MAX_DEPTH_M, false);
        (caption, depth)
    };
    let borehole_id = match data.get("borehole_id") {
        None => {
            errs.missing(vec![json!("borehole_id")], &whole);
            None
        }
        Some(v) => check_str(&mut errs, vec![json!("borehole_id")], v, 1, 64),
    };
    match (content_type, data_base64, depth, borehole_id) {
        (Some(content_type), Some(data_base64), Some(depth), Some(borehole_id))
            if errs.is_empty() =>
        {
            Ok(PhotoIn {
                content_type,
                data_base64,
                caption,
                depth,
                borehole_id,
            })
        }
        _ => Err(errs),
    }
}

/// `base64.b64decode(text, validate=True)`: strict alphabet and padding, any trailing bits.
fn strict_base64() -> GeneralPurpose {
    GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    )
}

impl PhotoIn {
    /// The image bytes after the size and type checks (the error text is answered 422).
    pub fn decoded(&self) -> Result<Vec<u8>, String> {
        let invalid = || "photo data is not valid base64".to_string();
        if !self.data_base64.is_ascii() {
            return Err(invalid());
        }
        let raw = strict_base64()
            .decode(self.data_base64.as_bytes())
            .map_err(|_| invalid())?;
        if raw.len() > MAX_PHOTO_BYTES {
            return Err("photo is larger than 2 MB".into());
        }
        let magic: &[u8] = match self.content_type.as_str() {
            "image/jpeg" => b"\xff\xd8\xff",
            "image/png" => b"\x89PNG\r\n\x1a\n",
            _ => b"RIFF",
        };
        let webp_ok =
            self.content_type != "image/webp" || raw.get(8..12) == Some(b"WEBP".as_slice());
        if !raw.starts_with(magic) || !webp_ok {
            return Err("photo content does not match its type".into());
        }
        Ok(raw)
    }
}

/// Adds a photo; more than `MAX_PHOTOS` is `AppError::Conflict` (`PhotoLimitError`).
pub fn add_photo(borehole_id: &str, photo: &PhotoIn, user_email: &str) -> AppResult<Record> {
    let raw = photo.decoded().map_err(AppError::Invalid)?;
    let photo_id = secrets::token_hex(12);
    let mut meta = Record::new();
    meta.insert("id".into(), json!(photo_id));
    meta.insert("caption".into(), json!(photo.caption));
    meta.insert("depth".into(), opt_f(photo.depth));
    meta.insert("content_type".into(), json!(photo.content_type));
    meta.insert("size".into(), json!(raw.len()));
    meta.insert("added_at".into(), json!(py::utc_now_iso_seconds()));
    meta.insert("added_by".into(), json!(user_email));
    docstore::with_lock(DOC, || {
        let mut data = load_all()?;
        let entry = data
            .entry(borehole_id.to_string())
            .or_insert_with(|| Value::Object(empty()));
        let Value::Object(entry) = entry else {
            return Err(AppError::Internal("details.json: invalid entry".into()));
        };
        let photos = entry.entry("photos").or_insert_with(|| json!([]));
        let Value::Array(photos) = photos else {
            return Err(AppError::Internal(
                "details.json: invalid photo list".into(),
            ));
        };
        if photos.len() >= MAX_PHOTOS {
            return Err(AppError::Conflict(format!(
                "A borehole can have at most {MAX_PHOTOS} photos"
            )));
        }
        let doc = json!({
            "type": photo.content_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&raw),
        });
        let name = photo_doc(&photo_id).ok_or_else(|| AppError::Internal("bad photo id".into()))?;
        docstore::write_text(&name, &pyjson::dumps(&doc, pyjson::Style::DEFAULT), false)?;
        photos.push(Value::Object(meta.clone()));
        save_all(&data)?;
        Ok(meta)
    })
}

/// (BoreholeID, metadata) of a photo, or `None`.
pub fn find_photo(photo_id: &str) -> AppResult<Option<(String, Record)>> {
    if !is_photo_id(photo_id) {
        return Ok(None);
    }
    for (borehole_id, entry) in load_all()? {
        if let Some(Value::Array(photos)) = entry.get("photos") {
            for meta in photos {
                if meta.get("id").and_then(Value::as_str) == Some(photo_id) {
                    let meta = meta.as_object().cloned().unwrap_or_default();
                    return Ok(Some((borehole_id, meta)));
                }
            }
        }
    }
    Ok(None)
}

/// The content type and bytes of a photo, or `None`.
pub fn read_photo(photo_id: &str) -> AppResult<Option<(String, Vec<u8>)>> {
    let Some(name) = photo_doc(photo_id) else {
        return Ok(None);
    };
    let Some(text) = docstore::read_text(&name)? else {
        return Ok(None);
    };
    let Ok(Value::Object(doc)) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    let (Some(kind), Some(Value::String(data))) = (doc.get("type"), doc.get("data")) else {
        return Ok(None);
    };
    // b64decode without validate=True: characters outside the alphabet are skipped.
    let cleaned: String = data
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        .collect();
    match strict_base64().decode(cleaned.as_bytes()) {
        Ok(bytes) => Ok(Some((py::str_of(kind), bytes))),
        Err(_) => Ok(None),
    }
}

/// Removes a photo; its metadata, or `None` when there is none.
pub fn delete_photo(photo_id: &str) -> AppResult<Option<Record>> {
    docstore::with_lock(DOC, || {
        let mut data = load_all()?;
        let mut found = None;
        for entry in data.values_mut() {
            if let Some(Value::Array(photos)) = entry.get_mut("photos") {
                if let Some(index) = photos
                    .iter()
                    .position(|m| m.get("id").and_then(Value::as_str) == Some(photo_id))
                {
                    found = Some(photos.remove(index));
                    break;
                }
            }
        }
        let Some(meta) = found else {
            return Ok(None);
        };
        save_all(&data)?;
        if let Some(doc) = photo_doc(photo_id) {
            docstore::delete(&doc)?;
        }
        Ok(Some(meta.as_object().cloned().unwrap_or_default()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn msgs(errs: &PydErrors) -> Vec<(String, String)> {
        errs.errors
            .iter()
            .map(|e| {
                (
                    py::str_of(&e["loc"]),
                    e["msg"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn rows_are_checked_like_pydantic() {
        // Expected values printed by pydantic for the same input.
        let errs = details_in(&obj(
            json!({"layers": [{"top": true, "base": "2"}, {"top": -1, "base": 1001},
            {"top": null, "base": 0}, {"top": "x", "base": 2}, {"top": 5, "base": 2}]}),
        ))
        .unwrap_err();
        assert_eq!(
            msgs(&errs),
            vec![
                (
                    "['layers', 1, 'top']".into(),
                    "Input should be greater than or equal to 0".into()
                ),
                (
                    "['layers', 1, 'base']".into(),
                    "Input should be less than or equal to 1000".into()
                ),
                (
                    "['layers', 2, 'top']".into(),
                    "Input should be a valid number".into()
                ),
                (
                    "['layers', 2, 'base']".into(),
                    "Input should be greater than 0".into()
                ),
                (
                    "['layers', 3, 'top']".into(),
                    "Input should be a valid number, unable to parse string as a number".into()
                ),
                (
                    "['layers', 4]".into(),
                    "Value error, layer base must be deeper than its top".into()
                ),
            ]
        );
        assert_eq!(errs.errors[0]["ctx"], json!({"ge": 0.0}));
        assert_eq!(
            errs.first_error(),
            "top: Input should be greater than or equal to 0"
        );
        let errs = details_in(&obj(json!({"spt": [{"depth": 1, "seat": true, "inc1": 2.0, "inc2": 2.5, "penetration_mm": 0},
            {"depth": 1, "seat": "3", "inc1": "4.0", "inc2": 201, "penetration_mm": 301}, {"depth": 2, "seat": null, "inc1": [1]}]})))
        .unwrap_err();
        assert_eq!(
            msgs(&errs),
            vec![
                (
                    "['spt', 0, 'inc2']".into(),
                    "Input should be a valid integer, got a number with a fractional part".into()
                ),
                (
                    "['spt', 0, 'penetration_mm']".into(),
                    "Input should be greater than or equal to 1".into()
                ),
                (
                    "['spt', 1, 'inc2']".into(),
                    "Input should be less than or equal to 200".into()
                ),
                (
                    "['spt', 1, 'penetration_mm']".into(),
                    "Input should be less than or equal to 300".into()
                ),
                (
                    "['spt', 2, 'seat']".into(),
                    "Input should be a valid integer".into()
                ),
                (
                    "['spt', 2, 'inc1']".into(),
                    "Input should be a valid integer".into()
                ),
            ]
        );
        let errs = details_in(&obj(json!({"samples": [{"top": 1, "type": "zz"}, {"top": 1, "type": null},
            {"top": 1, "base": 0.5, "type": "u", "ref": "x".repeat(21)}], "core": [{"top": 1, "base": 2, "tcr": 101, "scr": -1}]})))
        .unwrap_err();
        let types = "Value error, sample type must be one of U, UT, TW, P, D, B, SPTLS, C, W";
        assert_eq!(
            msgs(&errs),
            vec![
                ("['samples', 0, 'type']".into(), types.into()),
                ("['samples', 1, 'type']".into(), types.into()),
                (
                    "['samples', 2, 'ref']".into(),
                    "Value error, must be at most 20 characters".into()
                ),
                (
                    "['core', 0, 'tcr']".into(),
                    "Input should be less than or equal to 100".into()
                ),
                (
                    "['core', 0, 'scr']".into(),
                    "Input should be greater than or equal to 0".into()
                ),
            ]
        );
        let errs = details_in(&obj(
            json!({"layers": "x", "spt": [1], "expected_updated_at": 5}),
        ))
        .unwrap_err();
        assert_eq!(
            msgs(&errs),
            vec![
                (
                    "['expected_updated_at']".into(),
                    "Input should be a valid string".into()
                ),
                ("['layers']".into(), "Input should be a valid list".into()),
                (
                    "['spt', 0]".into(),
                    "Input should be a valid dictionary or instance of SPTTest".into()
                ),
            ]
        );
    }

    #[test]
    fn consistency_checks() {
        // test_details: overlap, tiny layers, duplicate SPT depths and sample references
        let err = |v: Value| details_in(&obj(v)).unwrap_err().first_error();
        assert_eq!(
            err(json!({"layers": [{"top": 0, "base": 3}, {"top": 2, "base": 5}]})),
            "Layers 0-3 m and 2-5 m overlap"
        );
        assert_eq!(
            err(json!({"layers": [{"top": 1.001, "base": 1.003}]})),
            "layers: layer base must be deeper than its top"
        );
        assert_eq!(
            err(
                json!({"spt": [{"depth": 1.501, "seat": 1, "inc1": 1}, {"depth": 1.504, "seat": 1, "inc1": 1}]})
            ),
            "Two SPT tests have the same depth"
        );
        assert_eq!(
            err(
                json!({"samples": [{"top": 1, "type": "D", "ref": "é1"}, {"top": 2, "type": "D", "ref": "E1"}]})
            ),
            "Two samples have the same reference"
        );
        assert_eq!(
            err(json!({"samples": [{"top": 1, "type": "D", "ref": "日本"}]})),
            "Sample references need letters or digits (A-Z, 0-9)"
        );
        assert_eq!(
            err(json!({"core": [{"top": 1, "base": 2, "tcr": 50, "scr": 60}]})),
            "core: SCR cannot be more than TCR"
        );
        let d = details_in(&obj(json!({
            "layers": [{"top": 2, "base": 5, "uscs": "sm"}, {"top": 0, "base": 2, "uscs": "CH", "description": "Lempung"}],
            "spt": [{"depth": 3, "seat": 2, "inc1": 5, "inc2": 6}],
            "samples": [{"top": 1, "base": 1.5, "type": "U", "ref": "U1"}],
            "unknown": 1,
        })))
        .unwrap();
        assert_eq!(
            d.layers.iter().map(|l| l.top).collect::<Vec<_>>(),
            vec![0.0, 2.0]
        );
        assert_eq!(d.layers[1].uscs, "SM");
        assert_eq!(
            (d.spt[0].n(), d.spt[0].reported()),
            (11, "N=11".to_string())
        );
        let dump = pyjson::compact(&Value::Object(d.dump()));
        assert_eq!(
            dump,
            r#"{"layers":[{"top":0.0,"base":2.0,"uscs":"CH","description":"Lempung"},{"top":2.0,"base":5.0,"uscs":"SM","description":""}],"spt":[{"depth":3.0,"seat":2,"inc1":5,"inc2":6,"penetration_mm":null,"remarks":""}],"samples":[{"top":1.0,"base":1.5,"type":"U","ref":"U1","remarks":""}],"core":[]}"#
        );
        let refusal = SptTest {
            depth: 10.0,
            seat: 30,
            inc1: 50,
            inc2: None,
            penetration_mm: Some(90),
            remarks: String::new(),
        };
        assert_eq!(refusal.reported(), "50/90mm");
    }

    #[test]
    fn photos_are_checked() {
        let jpeg = [b"\xff\xd8\xff\xe0".as_slice(), &[b'0'; 200]].concat();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
        let photo = photo_upload(&obj(
            json!({"borehole_id": "BH-9", "content_type": "image/jpeg",
            "data_base64": b64, "caption": "Core box 1", "depth": 25}),
        ))
        .unwrap();
        assert_eq!(photo.decoded().unwrap(), jpeg);
        assert_eq!(photo.depth, Some(25.0));
        let fake = PhotoIn {
            data_base64: base64::engine::general_purpose::STANDARD.encode(b"not an image"),
            ..photo.clone()
        };
        assert_eq!(
            fake.decoded().unwrap_err(),
            "photo content does not match its type"
        );
        let bad = PhotoIn {
            data_base64: "QQ==\n".into(),
            ..photo.clone()
        };
        assert_eq!(bad.decoded().unwrap_err(), "photo data is not valid base64");
        let trailing = PhotoIn {
            data_base64: "/9j/QR==".into(),
            ..photo
        };
        assert_eq!(trailing.decoded().unwrap(), b"\xff\xd8\xffA");
        let errs = photo_upload(&obj(
            json!({"content_type": "image/gif", "data_base64": "abc",
            "caption": "x".repeat(201), "depth": 1001}),
        ))
        .unwrap_err();
        assert_eq!(
            msgs(&errs),
            vec![
                (
                    "['content_type']".into(),
                    "Input should be 'image/jpeg', 'image/png' or 'image/webp'".into()
                ),
                (
                    "['data_base64']".into(),
                    "String should have at least 8 characters".into()
                ),
                (
                    "['caption']".into(),
                    "Value error, must be at most 200 characters".into()
                ),
                (
                    "['depth']".into(),
                    "Input should be less than or equal to 1000".into()
                ),
                ("['borehole_id']".into(), "Field required".into()),
            ]
        );
    }

    #[test]
    fn storage_round_trip() {
        crate::docstore::init_for_unit_tests();
        let id = "UNIT-DETAILS-1";
        let d = details_in(&obj(json!({"layers": [{"top": 0, "base": 1}],
            "spt": [{"depth": 10, "seat": 30, "inc1": 50, "penetration_mm": 90}]})))
        .unwrap();
        let (before, after) = save_details(id, &d, "x@example.com").unwrap();
        assert_eq!(before["layers"], json!([]));
        assert_eq!(after["spt"][0]["reported"], json!("50/90mm"));
        let stamp = after["updated_at"].as_str().unwrap().to_string();
        let stale = DetailsIn {
            expected_updated_at: Some("old".into()),
            ..d.clone()
        };
        let err = save_details(id, &stale, "y@example.com").unwrap_err();
        assert_eq!(err.detail_text(), format!("x@example.com saved this borehole at {stamp}; reload to see their changes before saving"));
        let got = get_details(id).unwrap();
        assert_eq!(
            got.keys().collect::<Vec<_>>(),
            [
                "layers",
                "spt",
                "samples",
                "core",
                "photos",
                "updated_at",
                "updated_by"
            ]
        );
        assert_eq!(
            got["layers"],
            json!([{"base": 1.0, "description": "", "top": 0.0, "uscs": ""}])
        );
        assert_eq!(got["spt"][0]["n"], json!(50));
        let text = docstore::read_text(DOC).unwrap().unwrap();
        assert!(text.contains(r#""UNIT-DETAILS-1":{"core":[],"layers":[{"base":1.0,"description":"","top":0.0,"uscs":""}],"photos":[],"samples":[],"spt":[{"depth":10.0,"inc1":50,"inc2":null,"penetration_mm":90,"remarks":"","seat":30}],"updated_at":"#));
        delete_details(id).unwrap();
        assert_eq!(get_details(id).unwrap()["layers"], json!([]));
    }
}
