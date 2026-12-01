//! Runs an engineering analysis from the inputs stored with it (port of `analysis_runner.py`).
//!
//! Pile capacity, liquefaction and the SPT corrections read the borehole's depth data (strata and
//! SPT) and the laboratory results of its samples, so the analysis follows the field and lab
//! data. Input errors (Python's `ValueError`) are answered 422 with their text; a store that
//! cannot be read keeps its own status.

use serde_json::{json, Map, Value};

use crate::calc::field::spt_correction;
use crate::calc::lab_ext::pile_notes;
use crate::calcbase::{
    axis, chart, float, fmt_g, item, parse_py_float, py_round, series_xy, table, Calc, CalcError,
    Data,
};
use crate::eng::engineering::{
    bearing_capacity_shallow, consolidation_settlement, liquefaction_spt, pile_capacity_decourt,
    pile_capacity_profile, BearingArgs, LiquefactionArgs, PileArgs, SettlementArgs,
};
use crate::eng::{slope, wall};
use crate::error::{AppError, AppResult};
use crate::records::{self, Record};
use crate::{hooks, py, seismic};

/// Where the runner reads borehole logs, depth data and lab tests (the stores, or test data).
pub trait Source {
    /// `storage.get_report(borehole_id)`.
    fn get_report(&self, borehole_id: &str) -> AppResult<Option<Record>>;
    /// `details.get_details(borehole_id)`: the public depth data (empty lists when none).
    fn details(&self, borehole_id: &str) -> AppResult<Value>;
    /// `records.list_records("lab_tests")`.
    fn lab_tests(&self) -> AppResult<Vec<Record>>;
}

/// Depth data of a borehole that has none.
pub fn empty_details() -> Value {
    json!({"layers": [], "spt": [], "samples": [], "core": [], "photos": []})
}

fn unavailable() -> AppError {
    AppError::http(503, "Borehole logs are not available")
}

/// The stores of the server (the core's service slots and the records engine).
pub struct Stores;

impl Source for Stores {
    fn get_report(&self, borehole_id: &str) -> AppResult<Option<Record>> {
        hooks::GET_REPORT.ok_or_else(unavailable)?(borehole_id)
    }

    fn details(&self, borehole_id: &str) -> AppResult<Value> {
        let all = hooks::ALL_DETAILS.ok_or_else(unavailable)?()?;
        Ok(all.get(borehole_id).cloned().unwrap_or_else(empty_details))
    }

    fn lab_tests(&self) -> AppResult<Vec<Record>> {
        records::list_records("lab_tests")
    }
}

/// `ValueError(text)`: answered 422 with the text.
fn value_error(text: impl Into<String>) -> AppError {
    AppError::http(422, text)
}

/// A calculation's `ValueError`: answered 422 with its text, as it is.
fn calc_error(err: CalcError) -> AppError {
    value_error(err.0)
}

/// `_opt`: an optional number (`None` for a missing or empty value).
fn opt(inputs: &Data, key: &str) -> AppResult<Option<f64>> {
    let value = match inputs.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.is_empty() => return Ok(None),
        Some(v) => v,
    };
    let number = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => parse_py_float(&s.replace(',', ".")),
        _ => None,
    };
    number
        .map(Some)
        .ok_or_else(|| value_error(format!("{key} must be a number")))
}

/// `_req`: a required number, or its default.
fn req(inputs: &Data, key: &str, default: Option<f64>) -> AppResult<f64> {
    match opt(inputs, key)? {
        Some(x) => Ok(x),
        None => default.ok_or_else(|| value_error(format!("{key} is required"))),
    }
}

/// `x if x else None` / `x or default` for an optional float (NaN is truthy in Python).
fn truthy_f(x: Option<f64>) -> Option<f64> {
    x.filter(|v| *v != 0.0)
}

fn as_f64(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

/// Python's `float(value)` of a stored value (lab test depths, SPT depths).
fn to_float(value: &Value) -> AppResult<f64> {
    crate::calc::py::to_float(value).map_err(calc_error)
}

/// `s["n"]`, or `inc1 + (inc2 or 0)` when N is not stored.
fn spt_n(test: &Value) -> Value {
    match test.get("n") {
        Some(n) if !n.is_null() => n.clone(),
        _ => {
            let inc = |k: &str| test.get(k).and_then(Value::as_i64).unwrap_or(0);
            json!(inc("inc1") + inc("inc2"))
        }
    }
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

struct Borehole {
    report: Record,
    depth: Value,
}

impl Borehole {
    fn id(&self) -> String {
        py::str_of(self.report.get("BoreholeID").unwrap_or(&Value::Null))
    }

    fn spt(&self) -> &[Value] {
        list(&self.depth, "spt")
    }

    fn layers(&self) -> &[Value] {
        list(&self.depth, "layers")
    }

    /// `[{"depth", "n"}]` for the pile and liquefaction analyses.
    fn spt_rows(&self) -> Value {
        Value::Array(
            self.spt()
                .iter()
                .map(|s| json!({"depth": s.get("depth"), "n": spt_n(s)}))
                .collect(),
        )
    }
}

/// `_borehole`: the chosen borehole's log and depth data (strata and SPT required).
fn borehole(inputs: &Data, src: &dyn Source) -> AppResult<Borehole> {
    let borehole_id = py::strip(&py::str_or_empty(inputs.get("borehole_id"))).to_string();
    if borehole_id.is_empty() {
        return Err(value_error("Choose a borehole"));
    }
    let report = src
        .get_report(&borehole_id)?
        .ok_or_else(|| value_error("Report not found"))?;
    let id = py::str_of(report.get("BoreholeID").unwrap_or(&Value::Null));
    let depth = src.details(&id)?;
    if list(&depth, "layers").is_empty() || list(&depth, "spt").is_empty() {
        return Err(value_error("This borehole needs strata and SPT data first"));
    }
    Ok(Borehole { report, depth })
}

/// `_lab_by_depth`: the finished lab tests of a borehole.
fn lab_of(borehole_id: &str, src: &dyn Source) -> AppResult<Vec<Record>> {
    let wanted = borehole_id.to_lowercase();
    Ok(src
        .lab_tests()?
        .into_iter()
        .filter(|t| {
            py::str_or_empty(t.get("borehole_id")).to_lowercase() == wanted
                && t.get("status").and_then(Value::as_str) == Some("done")
        })
        .collect())
}

/// `_layer_props`: strata with unit weight, fines and PI taken from lab tests inside each layer.
fn layer_props(layers: &[Value], lab: &[Record]) -> AppResult<Vec<Map<String, Value>>> {
    let mut out = Vec::new();
    for layer in layers {
        let (top, base) = (as_f64(layer.get("top")), as_f64(layer.get("base")));
        let mut props = Map::new();
        props.insert(
            "top".into(),
            layer.get("top").cloned().unwrap_or(Value::Null),
        );
        props.insert(
            "base".into(),
            layer.get("base").cloned().unwrap_or(Value::Null),
        );
        props.insert("uscs".into(), json!(py::str_or_empty(layer.get("uscs"))));
        for t in lab {
            let depth = match t.get("depth_top") {
                Some(v) if py::truthy(v) => to_float(v)?,
                _ => 0.0,
            };
            if !(top - 1e-9 <= depth && depth < base) {
                continue;
            }
            let empty = Map::new();
            let res = match t.get("results") {
                Some(Value::Object(r)) => r,
                _ => &empty,
            };
            let present = |key: &str| res.get(key).filter(|v| !v.is_null());
            let test_type = t.get("test_type").and_then(Value::as_str).unwrap_or("");
            if test_type == "grain_size" {
                if let Some(v) = present("fines") {
                    props.insert("fines".into(), v.clone());
                }
            }
            if test_type == "atterberg" {
                if let Some(v) = present("pi") {
                    props.insert("pi".into(), v.clone());
                }
            }
            if test_type == "density" || test_type == "moisture" {
                if let Some(v) = present("gamma_bulk") {
                    props.insert("gamma".into(), v.clone());
                    // max(g, g + 1)
                    let sat = match (v.as_i64(), v.as_f64()) {
                        (Some(i), _) if v.is_i64() => json!(i.max(i + 1)),
                        (_, Some(x)) => {
                            let y = x + 1.0;
                            float(if x >= y || y.is_nan() { x } else { y })
                        }
                        _ => v.clone(),
                    };
                    props.insert("gamma_sat".into(), sat);
                }
            }
        }
        out.push(props);
    }
    Ok(out)
}

/// `_groundwater`: the groundwater depth of the log, unless it says none was encountered.
fn groundwater(report: &Record) -> Option<f64> {
    let flag = py::str_of(report.get("GroundwaterEncountered").unwrap_or(&json!("")));
    if matches!(
        py::strip(&flag).to_lowercase().as_str(),
        "false" | "0" | "no"
    ) {
        return None;
    }
    parse_py_float(&py::str_or_empty(report.get("GroundwaterDepth_m")))
}

/// `_number`: `float(str(value).replace(",", "."))` or `None`.
fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(_)) => None,
        Some(Value::Number(n)) => n.as_f64(),
        Some(v) => parse_py_float(&py::str_of(v).replace(',', ".")),
    }
}

fn g(value: Option<&Value>) -> String {
    match value {
        Some(Value::Number(n)) => fmt_g(n.as_f64().unwrap_or(f64::NAN)),
        Some(v) => crate::calcbase::fmt(v),
        None => "None".into(),
    }
}

fn set(result: &mut Value, key: &str, value: Value) {
    if let Value::Object(map) = result {
        map.insert(key.to_string(), value);
    }
}

/// `analysis_runner.run(kind, inputs)` on the server's stores (the core's `ANALYSIS_RUNNER`).
pub fn run(kind: &str, inputs: &Value) -> AppResult<Value> {
    let empty = Map::new();
    let inputs = inputs.as_object().unwrap_or(&empty);
    run_with(kind, inputs, &Stores)
}

/// The analysis `kind` with its inputs, reading borehole data from `src`.
pub fn run_with(kind: &str, inputs: &Data, src: &dyn Source) -> AppResult<Value> {
    match kind {
        "bearing" => bearing(inputs),
        "pile" => pile(inputs, src),
        "settlement" => settlement(inputs),
        "liquefaction" => liquefaction(inputs, src),
        "bearing_table" => bearing_table(inputs),
        "site_class" => {
            let mut pairs: Vec<(f64, f64)> = Vec::new();
            if !py::strip(&py::str_or_empty(inputs.get("borehole_id"))).is_empty() {
                let found = borehole(inputs, src)?;
                for x in found.spt() {
                    let depth = to_float(x.get("depth").unwrap_or(&Value::Null))?;
                    let n = to_float(&spt_n(x))?;
                    pairs.push((depth, n));
                }
            }
            seismic::site_class_analysis(inputs, &pairs).map_err(calc_error)
        }
        "spt_correction" => spt_correction_run(inputs, src),
        "retaining_wall" => wall::analyse(inputs).map_err(calc_error),
        "slope" => slope::analyse(inputs).map_err(calc_error),
        _ => Err(value_error("Choose an analysis type")),
    }
}

fn bearing(inputs: &Data) -> AppResult<Value> {
    let l = opt(inputs, "L")?;
    let args = BearingArgs {
        b: req(inputs, "B", None)?,
        l: truthy_f(l),
        df: req(inputs, "Df", Some(0.0))?,
        c: req(inputs, "c", Some(0.0))?,
        phi_deg: req(inputs, "phi_deg", Some(0.0))?,
        gamma: req(inputs, "gamma", Some(18.0))?,
        gw_depth: opt(inputs, "gw_depth")?,
        gamma_sat: opt(inputs, "gamma_sat")?,
        fs: req(inputs, "fs", Some(3.0))?,
    };
    let mut result = bearing_capacity_shallow(&args).map_err(calc_error)?;
    let summary = format!(
        "q_allow = {} kPa (qu = {} kPa)",
        g(result.get("q_allow")),
        g(result.get("qu"))
    );
    set(&mut result, "summary", json!(summary));
    Ok(result)
}

fn pile(inputs: &Data, src: &dyn Source) -> AppResult<Value> {
    let data = borehole(inputs, src)?;
    let spt = data.spt_rows();
    let layers = Value::Array(
        data.layers()
            .iter()
            .map(|l| {
                json!({"top": l.get("top"), "base": l.get("base"), "uscs": py::str_or_empty(l.get("uscs"))})
            })
            .collect(),
    );
    let diameter = req(inputs, "diameter", None)?;
    let pile_type = match inputs.get("pile_type") {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => "driven".to_string(),
    };
    let fs_shaft = req(inputs, "fs_shaft", Some(2.5))?;
    let fs_tip = req(inputs, "fs_tip", Some(2.5))?;
    let length = req(inputs, "length", None)?;
    let args = PileArgs {
        diameter,
        spt: &spt,
        layers: &layers,
        pile_type: &pile_type,
        fs_shaft,
        fs_tip,
    };
    let mut result = pile_capacity_decourt(&args, length).map_err(calc_error)?;
    let profile = pile_capacity_profile(&args)
        .ok()
        .and_then(|p| p.get("profile").cloned())
        .unwrap_or_else(|| json!([]));
    set(&mut result, "profile", profile);
    let summary = match result.get("inputs") {
        Some(Value::Object(used)) => {
            let shown = used
                .get("length")
                .or_else(|| inputs.get("length"))
                .map_or_else(|| "None".to_string(), py::str_of);
            format!("Q_allow = {} kN, L = {shown} m", g(result.get("Qallow")))
        }
        _ => format!("Q_allow = {} kN", g(result.get("Qallow"))),
    };
    set(&mut result, "summary", json!(summary));
    // Chemistry tests of the borehole: concrete exposure class and corrosion of steel piles.
    let lab: Vec<Value> = lab_of(&data.id(), src)?
        .into_iter()
        .map(Value::Object)
        .collect();
    let mut notes: Vec<Value> = result
        .get("notes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    notes.extend(pile_notes(&lab).into_iter().map(Value::String));
    set(&mut result, "notes", Value::Array(notes));
    Ok(result)
}

fn settlement(inputs: &Data) -> AppResult<Value> {
    let layers = match inputs.get("layers") {
        Some(Value::Array(rows)) if !rows.is_empty() => Value::Array(rows.clone()),
        _ => return Err(value_error("Add at least one compressible layer")),
    };
    let l = opt(inputs, "L")?;
    let args = SettlementArgs {
        layers: &layers,
        q: req(inputs, "q", None)?,
        b: req(inputs, "B", None)?,
        l: truthy_f(l),
        df: req(inputs, "Df", Some(0.0))?,
        gw_depth: opt(inputs, "gw_depth")?,
    };
    let mut result = consolidation_settlement(&args).map_err(calc_error)?;
    let summary = format!("Settlement = {} mm", g(result.get("total_settlement_mm")));
    set(&mut result, "summary", json!(summary));
    Ok(result)
}

fn liquefaction(inputs: &Data, src: &dyn Source) -> AppResult<Value> {
    let data = borehole(inputs, src)?;
    let gw = match opt(inputs, "gw_depth")? {
        Some(x) => Some(x),
        None => groundwater(&data.report),
    };
    let gw = gw.ok_or_else(|| value_error("Enter the groundwater depth"))?;
    let spt = data.spt_rows();
    let lab = lab_of(&data.id(), src)?;
    let layers = Value::Array(
        layer_props(data.layers(), &lab)?
            .into_iter()
            .map(Value::Object)
            .collect(),
    );
    let hole = match opt(inputs, "borehole_diameter_mm")? {
        Some(x) => x,
        None => match data.report.get("BoreholeDiameter_mm") {
            Some(v) if py::truthy(v) => to_float(v).unwrap_or(100.0),
            _ => 100.0,
        },
    };
    let mut args = LiquefactionArgs::new(&spt, &layers, gw, req(inputs, "amax_g", None)?);
    args.magnitude = req(inputs, "magnitude", Some(7.5))?;
    args.energy_ratio = req(inputs, "energy_ratio", Some(60.0))?;
    args.borehole_diameter_mm = hole;
    let mut result = liquefaction_spt(&args).map_err(calc_error)?;
    let summary = match result.get("summary") {
        Some(v) if py::truthy(v) => v.clone(),
        _ => json!({}),
    };
    let count = summary.get("n_liquefiable").cloned().unwrap_or(json!(0));
    let shallowest = summary
        .get("shallowest_liquefiable_depth")
        .filter(|v| !v.is_null())
        .cloned();
    set(&mut result, "details", summary);
    let text = match shallowest {
        Some(depth) if py::truthy(&count) => format!(
            "{} SPT liquefiable, shallowest at {} m",
            py::str_of(&count),
            g(Some(&depth))
        ),
        _ => "No liquefiable SPT".to_string(),
    };
    set(&mut result, "summary", json!(text));
    Ok(result)
}

/// `_list`: 1 to 12 numbers separated by spaces, commas or semicolons.
fn number_list(inputs: &Data, key: &str, label: &str) -> AppResult<Vec<f64>> {
    let text = py::str_or_empty(inputs.get(key)).replace([';', ','], " ");
    let mut values = Vec::new();
    for part in py::split_ws(&text) {
        match parse_py_float(part) {
            Some(x) => values.push(x),
            None => {
                return Err(value_error(format!(
                    "{label}: enter numbers separated by spaces"
                )))
            }
        }
    }
    if values.is_empty() || values.len() > 12 {
        return Err(value_error(format!("{label}: enter 1 to 12 values")));
    }
    Ok(values)
}

/// `_bearing_table`: allowable bearing pressure for several footing widths and depths at once.
fn bearing_table(inputs: &Data) -> AppResult<Value> {
    let widths = number_list(inputs, "B_list", "Footing widths B")?;
    let depths = number_list(inputs, "Df_list", "Founding depths Df")?;
    let ratio = truthy_f(opt(inputs, "LB")?).unwrap_or(1.0);
    let fs = req(inputs, "fs", Some(3.0))?;
    let mut rows: Vec<Vec<f64>> = Vec::new();
    let mut best: Option<f64> = None;
    for &df in &depths {
        let mut row = vec![df];
        for &b in &widths {
            let args = BearingArgs {
                b,
                l: if ratio < 50.0 { Some(b * ratio) } else { None },
                df,
                c: req(inputs, "c", Some(0.0))?,
                phi_deg: req(inputs, "phi_deg", Some(0.0))?,
                gamma: req(inputs, "gamma", Some(18.0))?,
                gw_depth: opt(inputs, "gw_depth")?,
                gamma_sat: opt(inputs, "gamma_sat")?,
                fs,
            };
            let out = bearing_capacity_shallow(&args).map_err(calc_error)?;
            let q = as_f64(out.get("q_allow"));
            row.push(py_round(q, 1));
            // max(best, q): the first of equal values, NaN only when it comes first.
            best = Some(match best {
                None => q,
                Some(b) => {
                    if q > b {
                        q
                    } else {
                        b
                    }
                }
            });
        }
        rows.push(row);
    }
    let mut notes = vec![
        "Each cell is q_allow = qu / FS in kPa for that width (columns) and founding depth (rows)."
            .to_string(),
        "L/B = 1 is a square footing; enter a large L/B (e.g. 100) for a strip footing.".into(),
        "Preliminary estimate only; results must be checked by a qualified geotechnical engineer."
            .into(),
    ];
    if fs < 3.0 {
        notes.insert(
            0,
            "Factor of safety below 3: SNI 8460:2017 asks for FS ≥ 3 for shallow foundations."
                .into(),
        );
    }
    let data: Vec<Value> = rows
        .iter()
        .map(|r| {
            let points: Vec<(f64, f64)> =
                widths.iter().copied().zip(r[1..].iter().copied()).collect();
            series_xy(&format!("Df = {} m", fmt_g(r[0])), &points, "both", false)
        })
        .collect();
    let charts = vec![chart(
        "Allowable bearing pressure",
        axis("Footing width B (m)", false, false),
        axis("q_allow (kPa)", false, false),
        data,
    )];
    let mut columns: Vec<String> = vec!["Df (m) / B (m)".into()];
    columns.extend(widths.iter().map(|b| fmt_g(*b)));
    let column_refs: Vec<&str> = columns.iter().map(String::as_str).collect();
    let table_rows: Vec<Vec<Value>> = rows
        .iter()
        .map(|r| r.iter().map(|x| float(*x)).collect())
        .collect();
    // round(best or 0, 1): an int 0 when the best value is zero.
    let best_value = match truthy_f(best) {
        Some(b) => float(py_round(b, 1)),
        None => json!(0),
    };
    Ok(Calc {
        summary: vec![
            item("q_allow max", best_value, "kPa"),
            item("FS", float(fs), ""),
        ],
        values: vec![
            item("Factor of safety", float(fs), ""),
            item("L/B", float(ratio), ""),
        ],
        tables: vec![table("q_allow (kPa)", &column_refs, table_rows, None, None)],
        charts,
        notes,
        method: "Vesic bearing capacity factors with De Beer shape and Hansen depth factors".into(),
        lab: None,
    }
    .to_value())
}

/// `_spt_correction`: N60 and (N1)60 for every SPT of a borehole; soil type and unit weight come
/// from the strata.
fn spt_correction_run(inputs: &Data, src: &dyn Source) -> AppResult<Value> {
    let data = borehole(inputs, src)?;
    let lab = lab_of(&data.id(), src)?;
    let layers = layer_props(data.layers(), &lab)?;
    let gw = match opt(inputs, "gw_depth")? {
        Some(x) => Some(x),
        None => groundwater(&data.report),
    };
    let gamma = opt(inputs, "gamma")?;
    let mut rows: Vec<Map<String, Value>> = Vec::new();
    for s in data.spt() {
        let depth = to_float(s.get("depth").unwrap_or(&Value::Null))?;
        let layer = layers
            .iter()
            .find(|x| as_f64(x.get("top")) - 1e-9 <= depth && depth < as_f64(x.get("base")))
            .or(layers.last());
        let uscs = layer.map_or(String::new(), |l| py::str_or_empty(l.get("uscs")));
        let unit_weight = match layer.and_then(|l| l.get("gamma")) {
            Some(v) if py::truthy(v) => v.clone(),
            _ => gamma.map_or(Value::Null, float),
        };
        let mut row = Map::new();
        row.insert("depth".into(), float(depth));
        row.insert("n".into(), spt_n(s));
        row.insert(
            "penetration_mm".into(),
            s.get("penetration_mm").cloned().unwrap_or(Value::Null),
        );
        row.insert("uscs".into(), json!(uscs));
        row.insert("unit_weight".into(), unit_weight);
        rows.push(row);
    }
    let energy_ratio = req(inputs, "energy_ratio", Some(60.0))?;
    let diameter = truthy_f(opt(inputs, "borehole_diameter_mm")?)
        .or_else(|| truthy_f(number(data.report.get("BoreholeDiameter_mm"))))
        .unwrap_or(100.0);
    let sampler = match inputs.get("sampler_liners") {
        Some(v) if py::truthy(v) => py::str_of(v),
        _ => "no".to_string(),
    };
    let stick_up = truthy_f(opt(inputs, "rod_extra_m")?).unwrap_or(0.0);
    let mut header = Map::new();
    header.insert("energy_ratio".into(), float(energy_ratio));
    header.insert("borehole_diameter".into(), float(diameter));
    header.insert(
        "sampler".into(),
        json!(if sampler == "yes" {
            "standard"
        } else {
            "no_liner"
        }),
    );
    header.insert("stick_up".into(), float(stick_up));
    header.insert("groundwater".into(), gw.map_or(Value::Null, float));
    let refs: Vec<&Map<String, Value>> = rows.iter().collect();
    spt_correction(&header, &refs).map_err(calc_error)
}

#[cfg(test)]
#[path = "analysis_runner_tests.rs"]
mod tests;
