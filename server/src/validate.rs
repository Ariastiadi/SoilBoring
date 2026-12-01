//! Request input checked the way FastAPI and pydantic check it, with the same 422 answer:
//! `{"detail": [{"type", "loc", "msg", "input", "ctx"?}, ...]}`. The interface shows `msg`
//! (prefixed with the last part of `loc`), so these texts follow pydantic's.
//!
//! Usage in a handler:
//!
//! ```ignore
//! async fn login(body: JsonBody) -> AppResult<Json<Value>> {
//!     let mut v = Validator::body(body)?;          // 422 when the body is missing or not an object
//!     let email = v.email("email");
//!     let password = v.str("password", 1, 256);
//!     let otp = v.opt_str("otp", 32);
//!     v.finish()?;                                  // 422 with every error found
//!     ...
//! }
//! ```

use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use serde_json::{json, Map, Value};

use crate::error::AppError;
use crate::py;

/// The parsed JSON body of a request (`None` when the body is empty). Bodies that are not JSON
/// (by content type) are kept as a string, so a model check answers "valid dictionary" like FastAPI.
#[derive(Debug, Clone)]
pub struct JsonBody(pub Option<Value>);

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let content_type = req
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_ascii_lowercase());
        let bytes = Bytes::from_request(req, state).await.map_err(|err| {
            if err.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
                AppError::http(413, "Request body is too large")
            } else {
                AppError::http(400, "There was an error parsing the body")
            }
        })?;
        if bytes.is_empty() {
            return Ok(JsonBody(None));
        }
        let is_json = match &content_type {
            None => true,
            Some(ct) => {
                let essence = ct.split(';').next().unwrap_or("").trim();
                let (main, sub) = essence.split_once('/').unwrap_or((essence, ""));
                main == "application" && (sub == "json" || sub.ends_with("+json"))
            }
        };
        if !is_json {
            return Ok(JsonBody(Some(Value::String(
                String::from_utf8_lossy(&bytes).into_owned(),
            ))));
        }
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => Ok(JsonBody(Some(value))),
            Err(err) => {
                let position = err.column();
                Err(AppError::http_value(
                    422,
                    json!([{
                        "type": "json_invalid", "loc": ["body", position], "msg": "JSON decode error",
                        "input": {}, "ctx": {"error": err.to_string()},
                    }]),
                ))
            }
        }
    }
}

/// The query string as (name, value) pairs; a repeated name gives its last value.
#[derive(Debug, Clone, Default)]
pub struct QueryParams(pub Vec<(String, String)>);

impl QueryParams {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

impl<S: Send + Sync> FromRequestParts<S> for QueryParams {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or("");
        let pairs = form_pairs(query);
        Ok(QueryParams(pairs))
    }
}

/// `application/x-www-form-urlencoded` pairs (`+` is a space).
fn form_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let decode = |s: &str| {
                percent_encoding::percent_decode_str(&s.replace('+', " "))
                    .decode_utf8_lossy()
                    .into_owned()
            };
            (decode(k), decode(v))
        })
        .collect()
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Collects pydantic-style errors for one model (body) or one set of query parameters.
pub struct Validator {
    loc: Vec<Value>,
    obj: Map<String, Value>,
    input: Value,
    errors: Vec<Value>,
}

impl Validator {
    /// A body model: 422 at once when the body is missing or not an object.
    pub fn body(body: JsonBody) -> Result<Self, AppError> {
        match body.0 {
            None => Err(AppError::http_value(
                422,
                json!([{"type": "missing", "loc": ["body"], "msg": "Field required", "input": null}]),
            )),
            Some(Value::Object(obj)) => Ok(Validator {
                loc: vec![json!("body")],
                input: Value::Object(obj.clone()),
                obj,
                errors: Vec::new(),
            }),
            Some(other) => Err(AppError::http_value(
                422,
                json!([{"type": "model_attributes_type", "loc": ["body"],
                        "msg": "Input should be a valid dictionary or object to extract fields from", "input": other}]),
            )),
        }
    }

    /// A `Dict[str, Any] = Body(...)` parameter: the body itself must be an object.
    pub fn body_dict(body: JsonBody) -> Result<Map<String, Value>, AppError> {
        match body.0 {
            None => Err(AppError::http_value(
                422,
                json!([{"type": "missing", "loc": ["body"], "msg": "Field required", "input": null}]),
            )),
            Some(Value::Object(obj)) => Ok(obj),
            Some(other) => Err(AppError::http_value(
                422,
                json!([{"type": "dict_type", "loc": ["body"], "msg": "Input should be a valid dictionary", "input": other}]),
            )),
        }
    }

    /// Query parameters (`loc` starts with "query").
    pub fn query(params: &QueryParams) -> Self {
        let mut obj = Map::new();
        for (k, v) in &params.0 {
            obj.insert(k.clone(), Value::String(v.clone()));
        }
        Validator {
            loc: vec![json!("query")],
            input: Value::Object(obj.clone()),
            obj,
            errors: Vec::new(),
        }
    }

    /// A nested object (e.g. one row of a list); errors are added to `self` with the longer `loc`.
    fn nested(&self, extra: &[Value], value: &Value) -> Option<Validator> {
        let mut loc = self.loc.clone();
        loc.extend_from_slice(extra);
        match value {
            Value::Object(obj) => Some(Validator {
                loc,
                input: value.clone(),
                obj: obj.clone(),
                errors: Vec::new(),
            }),
            _ => None,
        }
    }

    fn error(
        &mut self,
        field: &[Value],
        kind: &str,
        msg: String,
        input: &Value,
        ctx: Option<Value>,
    ) {
        let mut loc = self.loc.clone();
        loc.extend_from_slice(field);
        let mut err = json!({"type": kind, "loc": loc, "msg": msg, "input": input});
        if let (Some(ctx), Value::Object(map)) = (ctx, &mut err) {
            map.insert("ctx".into(), ctx);
        }
        self.errors.push(err);
    }

    fn missing(&mut self, name: &str) {
        let input = self.input.clone();
        self.error(
            &[json!(name)],
            "missing",
            "Field required".into(),
            &input,
            None,
        );
    }

    /// The raw value of a field (`None` when absent).
    pub fn raw(&self, name: &str) -> Option<&Value> {
        self.obj.get(name)
    }

    fn check_str(
        &mut self,
        field: &[Value],
        value: &Value,
        min: usize,
        max: usize,
    ) -> Option<String> {
        let Value::String(s) = value else {
            self.error(
                field,
                "string_type",
                "Input should be a valid string".into(),
                value,
                None,
            );
            return None;
        };
        let n = py::len(s);
        if n < min {
            self.error(
                field,
                "string_too_short",
                format!("String should have at least {min} character{}", plural(min)),
                value,
                Some(json!({"min_length": min})),
            );
            return None;
        }
        if n > max {
            self.error(
                field,
                "string_too_long",
                format!("String should have at most {max} character{}", plural(max)),
                value,
                Some(json!({"max_length": max})),
            );
            return None;
        }
        Some(s.clone())
    }

    /// A required string with length limits (in characters).
    pub fn str(&mut self, name: &str, min: usize, max: usize) -> String {
        match self.obj.get(name).cloned() {
            None => {
                self.missing(name);
                String::new()
            }
            Some(value) => self
                .check_str(&[json!(name)], &value, min, max)
                .unwrap_or_default(),
        }
    }

    /// A string with a default.
    pub fn str_or(&mut self, name: &str, default: &str, min: usize, max: usize) -> String {
        match self.obj.get(name).cloned() {
            None => default.to_string(),
            Some(value) => self
                .check_str(&[json!(name)], &value, min, max)
                .unwrap_or_default(),
        }
    }

    /// An optional string (`None` when absent or null).
    pub fn opt_str(&mut self, name: &str, max: usize) -> Option<String> {
        match self.obj.get(name).cloned() {
            None | Some(Value::Null) => None,
            Some(value) => self.check_str(&[json!(name)], &value, 0, max),
        }
    }

    /// A string that must match a pattern (`pattern` is the text pydantic reports).
    pub fn str_pattern(
        &mut self,
        name: &str,
        default: Option<&str>,
        pattern: &str,
        ok: impl Fn(&str) -> bool,
    ) -> String {
        let value = match (self.obj.get(name).cloned(), default) {
            (None, Some(d)) => return d.to_string(),
            (None, None) => {
                self.missing(name);
                return String::new();
            }
            (Some(v), _) => v,
        };
        let Some(s) = self.check_str(&[json!(name)], &value, 0, usize::MAX) else {
            return String::new();
        };
        if !ok(&s) {
            self.error(
                &[json!(name)],
                "string_pattern_mismatch",
                format!("String should match pattern '{pattern}'"),
                &value,
                Some(json!({"pattern": pattern})),
            );
        }
        s
    }

    /// The `Email` type: a string run through `normalize_email`.
    pub fn email(&mut self, name: &str) -> String {
        let Some(value) = self.obj.get(name).cloned() else {
            self.missing(name);
            return String::new();
        };
        let Some(s) = self.check_str(&[json!(name)], &value, 0, usize::MAX) else {
            return String::new();
        };
        match crate::auth::normalize_email(&s) {
            Ok(email) => email,
            Err(message) => {
                self.error(
                    &[json!(name)],
                    "value_error",
                    format!("Value error, {message}"),
                    &value,
                    Some(json!({"error": {}})),
                );
                String::new()
            }
        }
    }

    /// A `Literal[...]` string.
    pub fn literal(&mut self, name: &str, choices: &[&str]) -> String {
        let Some(value) = self.obj.get(name).cloned() else {
            self.missing(name);
            return String::new();
        };
        match value.as_str() {
            Some(s) if choices.contains(&s) => s.to_string(),
            _ => {
                let quoted: Vec<String> = choices.iter().map(|c| format!("'{c}'")).collect();
                let expected = match quoted.split_last() {
                    Some((last, rest)) if !rest.is_empty() => {
                        format!("{} or {last}", rest.join(", "))
                    }
                    _ => quoted.join(""),
                };
                self.error(
                    &[json!(name)],
                    "literal_error",
                    format!("Input should be {expected}"),
                    &value,
                    Some(json!({"expected": expected})),
                );
                String::new()
            }
        }
    }

    /// A `List[str]` with at most `max_len` items (`required`: no default).
    pub fn str_list(&mut self, name: &str, max_len: usize, required: bool) -> Vec<String> {
        let value = match self.obj.get(name).cloned() {
            None if required => {
                self.missing(name);
                return Vec::new();
            }
            None => return Vec::new(),
            Some(v) => v,
        };
        let Value::Array(items) = &value else {
            self.error(
                &[json!(name)],
                "list_type",
                "Input should be a valid list".into(),
                &value,
                None,
            );
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            if let Some(s) = self.check_str(&[json!(name), json!(i)], item, 0, usize::MAX) {
                out.push(s);
            }
        }
        if items.len() > max_len {
            self.error(
                &[json!(name)],
                "too_long",
                format!("List should have at most {max_len} item{} after validation, not {}", plural(max_len), items.len()),
                &value,
                Some(json!({"field_type": "List", "max_length": max_len, "actual_length": items.len()})),
            );
        }
        out
    }

    /// A `Dict[str, Any]` field with an empty default.
    pub fn dict_or_empty(&mut self, name: &str) -> Map<String, Value> {
        match self.obj.get(name).cloned() {
            None => Map::new(),
            Some(Value::Object(m)) => m,
            Some(other) => {
                self.error(
                    &[json!(name)],
                    "dict_type",
                    "Input should be a valid dictionary".into(),
                    &other,
                    None,
                );
                Map::new()
            }
        }
    }

    fn check_float(&mut self, field: &[Value], value: &Value) -> Option<f64> {
        match value {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => match crate::calcbase::parse_py_float(s) {
                Some(x) => Some(x),
                None => {
                    self.error(
                        field,
                        "float_parsing",
                        "Input should be a valid number, unable to parse string as a number".into(),
                        value,
                        None,
                    );
                    None
                }
            },
            _ => {
                self.error(
                    field,
                    "float_type",
                    "Input should be a valid number".into(),
                    value,
                    None,
                );
                None
            }
        }
    }

    /// An `Optional[float]` (`None` when absent or null).
    pub fn opt_float(&mut self, name: &str) -> Option<f64> {
        match self.obj.get(name).cloned() {
            None | Some(Value::Null) => None,
            Some(value) => self.check_float(&[json!(name)], &value),
        }
    }

    /// A required float within `[ge, le]`.
    pub fn float_range(&mut self, name: &str, ge: f64, le: f64) -> f64 {
        let Some(value) = self.obj.get(name).cloned() else {
            self.missing(name);
            return 0.0;
        };
        let Some(x) = self.check_float(&[json!(name)], &value) else {
            return 0.0;
        };
        if x < ge || x.is_nan() {
            self.error(
                &[json!(name)],
                "greater_than_equal",
                format!(
                    "Input should be greater than or equal to {}",
                    py::float_repr(ge).trim_end_matches(".0")
                ),
                &value,
                Some(json!({"ge": ge})),
            );
        } else if x > le {
            self.error(
                &[json!(name)],
                "less_than_equal",
                format!(
                    "Input should be less than or equal to {}",
                    py::float_repr(le).trim_end_matches(".0")
                ),
                &value,
                Some(json!({"le": le})),
            );
        }
        x
    }

    fn check_int(&mut self, field: &[Value], value: &Value) -> Option<i64> {
        let parse_err = |v: &mut Validator| {
            v.error(
                field,
                "int_parsing",
                "Input should be a valid integer, unable to parse string as an integer".into(),
                value,
                None,
            );
            None
        };
        match value {
            Value::Number(n) => {
                match n.as_i64() {
                    Some(i) => Some(i),
                    None => {
                        let x = n.as_f64().unwrap_or(f64::NAN);
                        if x.fract() == 0.0 && x.is_finite() {
                            Some(x as i64)
                        } else {
                            self.error(field, "int_from_float", "Input should be a valid integer, got a number with a fractional part".into(), value, None);
                            None
                        }
                    }
                }
            }
            Value::Bool(b) => Some(i64::from(*b)),
            Value::String(s) => {
                let t = py::strip(s);
                if let Ok(i) = t.parse::<i64>() {
                    return Some(i);
                }
                match t.parse::<f64>() {
                    Ok(x) if x.fract() == 0.0 && x.is_finite() && t.contains('.') => Some(x as i64),
                    _ => parse_err(self),
                }
            }
            _ => {
                self.error(
                    field,
                    "int_type",
                    "Input should be a valid integer".into(),
                    value,
                    None,
                );
                None
            }
        }
    }

    /// An `Optional[int]`.
    pub fn opt_int(&mut self, name: &str) -> Option<i64> {
        match self.obj.get(name).cloned() {
            None | Some(Value::Null) => None,
            Some(value) => self.check_int(&[json!(name)], &value),
        }
    }

    /// An int with a default and `ge`/`le` limits.
    pub fn int_range(&mut self, name: &str, default: i64, ge: i64, le: i64) -> i64 {
        let Some(value) = self.obj.get(name).cloned() else {
            return default;
        };
        let Some(i) = self.check_int(&[json!(name)], &value) else {
            return default;
        };
        if i < ge {
            self.error(
                &[json!(name)],
                "greater_than_equal",
                format!("Input should be greater than or equal to {ge}"),
                &value,
                Some(json!({"ge": ge})),
            );
        } else if i > le {
            self.error(
                &[json!(name)],
                "less_than_equal",
                format!("Input should be less than or equal to {le}"),
                &value,
                Some(json!({"le": le})),
            );
        }
        i
    }

    /// A `List[Model]` with at most `max_len` items; `each` reads one item's fields.
    pub fn objects<T>(
        &mut self,
        name: &str,
        max_len: usize,
        required: bool,
        mut each: impl FnMut(&mut Validator) -> T,
    ) -> Vec<T> {
        let value = match self.obj.get(name).cloned() {
            None if required => {
                self.missing(name);
                return Vec::new();
            }
            None => return Vec::new(),
            Some(v) => v,
        };
        let Value::Array(items) = &value else {
            self.error(
                &[json!(name)],
                "list_type",
                "Input should be a valid list".into(),
                &value,
                None,
            );
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            match self.nested(&[json!(name), json!(i)], item) {
                Some(mut sub) => {
                    out.push(each(&mut sub));
                    self.errors.extend(sub.errors);
                }
                None => self.error(
                    &[json!(name), json!(i)],
                    "model_attributes_type",
                    "Input should be a valid dictionary or object to extract fields from".into(),
                    item,
                    None,
                ),
            }
        }
        if items.len() > max_len {
            self.error(
                &[json!(name)],
                "too_long",
                format!("List should have at most {max_len} item{} after validation, not {}", plural(max_len), items.len()),
                &value,
                Some(json!({"field_type": "List", "max_length": max_len, "actual_length": items.len()})),
            );
        }
        out
    }

    /// A `List[Dict[str, Any]]` with a default of `[]` and at most `max_len` items. Like
    /// pydantic, a list that is too long only gives the length error.
    pub fn dict_list(&mut self, name: &str, max_len: usize) -> Vec<Map<String, Value>> {
        let value = match self.obj.get(name).cloned() {
            None => return Vec::new(),
            Some(v) => v,
        };
        let Value::Array(items) = &value else {
            self.error(
                &[json!(name)],
                "list_type",
                "Input should be a valid list".into(),
                &value,
                None,
            );
            return Vec::new();
        };
        if items.len() > max_len {
            self.error(
                &[json!(name)],
                "too_long",
                format!("List should have at most {max_len} item{} after validation, not {}", plural(max_len), items.len()),
                &value,
                Some(json!({"field_type": "List", "max_length": max_len, "actual_length": items.len()})),
            );
            return Vec::new();
        }
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            match item {
                Value::Object(m) => out.push(m.clone()),
                other => self.error(
                    &[json!(name), json!(i)],
                    "dict_type",
                    "Input should be a valid dictionary".into(),
                    other,
                    None,
                ),
            }
        }
        out
    }

    /// An `Optional[float]` with `ge`/`le` limits (`None` when absent or null). As in pydantic,
    /// the upper limit is checked first, so NaN fails it.
    pub fn opt_float_limits(&mut self, name: &str, ge: f64, le: f64) -> Option<f64> {
        let value = match self.obj.get(name).cloned() {
            None | Some(Value::Null) => return None,
            Some(v) => v,
        };
        let x = self.check_float(&[json!(name)], &value)?;
        #[allow(clippy::neg_cmp_op_on_partial_ord)]
        if !(x <= le) {
            self.error(
                &[json!(name)],
                "less_than_equal",
                format!(
                    "Input should be less than or equal to {}",
                    py::float_repr(le).trim_end_matches(".0")
                ),
                &value,
                Some(json!({"le": le})),
            );
        } else if x < ge {
            self.error(
                &[json!(name)],
                "greater_than_equal",
                format!(
                    "Input should be greater than or equal to {}",
                    py::float_repr(ge).trim_end_matches(".0")
                ),
                &value,
                Some(json!({"ge": ge})),
            );
        }
        Some(x)
    }

    /// Whether any error was found so far.
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// Adds the errors of another validator (e.g. query and body checked together).
    pub fn merge(&mut self, other: Validator) {
        self.errors.extend(other.errors);
    }

    /// `Ok` when every check passed, else the 422 answer with all errors.
    pub fn finish(self) -> Result<(), AppError> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(AppError::http_value(422, Value::Array(self.errors)))
        }
    }
}

// Lists of booleans and lists with a minimum length (work coordination routes).
impl Validator {
    fn list_length_ok(
        &mut self,
        name: &str,
        value: &Value,
        len: usize,
        min: usize,
        max: usize,
    ) -> bool {
        if len > max {
            self.error(
                &[json!(name)],
                "too_long",
                format!(
                    "List should have at most {max} item{} after validation, not {len}",
                    plural(max)
                ),
                value,
                Some(json!({"field_type": "List", "max_length": max, "actual_length": len})),
            );
            return false;
        }
        if len < min {
            self.error(
                &[json!(name)],
                "too_short",
                format!(
                    "List should have at least {min} item{} after validation, not {len}",
                    plural(min)
                ),
                value,
                Some(json!({"field_type": "List", "min_length": min, "actual_length": len})),
            );
            return false;
        }
        true
    }

    /// An `Optional[List[bool]]` with at most `max_len` items (pydantic's lax booleans).
    pub fn opt_bool_list(&mut self, name: &str, max_len: usize) -> Option<Vec<bool>> {
        let value = match self.obj.get(name).cloned() {
            None | Some(Value::Null) => return None,
            Some(v) => v,
        };
        let Value::Array(items) = &value else {
            self.error(
                &[json!(name)],
                "list_type",
                "Input should be a valid list".into(),
                &value,
                None,
            );
            return None;
        };
        if !self.list_length_ok(name, &value, items.len(), 0, max_len) {
            return None;
        }
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let parsed = match item {
                Value::Bool(b) => Ok(*b),
                Value::Number(n) => match n.as_f64() {
                    Some(x) if x == 0.0 || x == 1.0 => Ok(x == 1.0),
                    Some(x) if x.fract() == 0.0 => Err("bool_parsing"),
                    _ => Err("bool_type"),
                },
                Value::String(s) => match s.to_lowercase().as_str() {
                    "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
                    "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
                    _ => Err("bool_parsing"),
                },
                _ => Err("bool_type"),
            };
            match parsed {
                Ok(b) => out.push(b),
                Err(kind) => {
                    let msg = if kind == "bool_parsing" {
                        "Input should be a valid boolean, unable to interpret input"
                    } else {
                        "Input should be a valid boolean"
                    };
                    self.error(&[json!(name), json!(i)], kind, msg.into(), item, None);
                }
            }
        }
        Some(out)
    }

    /// A required `List[str]` with `min_len` to `max_len` items.
    pub fn str_list_min(&mut self, name: &str, min_len: usize, max_len: usize) -> Vec<String> {
        let Some(value) = self.obj.get(name).cloned() else {
            self.missing(name);
            return Vec::new();
        };
        let Value::Array(items) = &value else {
            self.error(
                &[json!(name)],
                "list_type",
                "Input should be a valid list".into(),
                &value,
                None,
            );
            return Vec::new();
        };
        if !self.list_length_ok(name, &value, items.len(), min_len, max_len) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            if let Some(s) = self.check_str(&[json!(name), json!(i)], item, 0, usize::MAX) {
                out.push(s);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pydantic_messages() {
        let mut v = Validator::body(JsonBody(Some(
            json!({"email": "x", "password": "", "role": "boss", "ids": ["a", "b"]}),
        )))
        .unwrap();
        v.email("email");
        v.str("password", 1, 256);
        v.literal("role", &["admin", "manager", "client"]);
        v.str_list("ids", 1, false);
        v.str("missing", 1, 2);
        let err = v.finish().unwrap_err();
        let AppError::Http { detail, .. } = err else {
            panic!()
        };
        let msgs: Vec<&str> = detail
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["msg"].as_str().unwrap())
            .collect();
        assert_eq!(
            msgs,
            vec![
                "Value error, Enter a valid email address (name@domain)",
                "String should have at least 1 character",
                "Input should be 'admin', 'manager' or 'client'",
                "List should have at most 1 item after validation, not 2",
                "Field required",
            ]
        );
        assert!(
            Validator::body(JsonBody(None)).is_err()
                && Validator::body(JsonBody(Some(json!([1])))).is_err()
        );
        assert_eq!(
            form_pairs("a=1&b=x+y&a=%C3%A4"),
            vec![
                ("a".into(), "1".into()),
                ("b".into(), "x y".into()),
                ("a".into(), "ä".into())
            ]
        );
    }
}
