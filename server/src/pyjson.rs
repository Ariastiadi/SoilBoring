//! Python's `json.dumps` output, so documents written by the Rust server are byte-for-byte the
//! ones the Python server writes (`users.json` with `indent=2`, records compact without ASCII
//! escaping, token payloads compact with ASCII escaping).

use serde_json::Value;

use crate::py::float_repr;

/// The `json.dumps` options that matter for the stored documents.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub indent: Option<usize>,
    pub ensure_ascii: bool,
    pub item_sep: &'static str,
    pub key_sep: &'static str,
}

impl Style {
    /// `json.dumps(v, ensure_ascii=False, separators=(",", ":"))`.
    pub const COMPACT: Style = Style {
        indent: None,
        ensure_ascii: false,
        item_sep: ",",
        key_sep: ":",
    };
    /// `json.dumps(v, separators=(",", ":"))`.
    pub const COMPACT_ASCII: Style = Style {
        indent: None,
        ensure_ascii: true,
        item_sep: ",",
        key_sep: ":",
    };
    /// `json.dumps(v)`.
    pub const DEFAULT: Style = Style {
        indent: None,
        ensure_ascii: true,
        item_sep: ", ",
        key_sep: ": ",
    };
    /// `json.dumps(v, indent=2)`.
    pub const INDENT2: Style = Style {
        indent: Some(2),
        ensure_ascii: true,
        item_sep: ",",
        key_sep: ": ",
    };
}

/// `json.dumps(value, ...)` with the given style.
pub fn dumps(value: &Value, style: Style) -> String {
    let mut out = String::new();
    write_value(&mut out, value, style, 0);
    out
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`: the record format.
pub fn compact(value: &Value) -> String {
    dumps(value, Style::COMPACT)
}

fn newline(out: &mut String, style: Style, level: usize) {
    if let Some(indent) = style.indent {
        out.push('\n');
        out.push_str(&" ".repeat(indent * level));
    }
}

fn write_value(out: &mut String, value: &Value, style: Style, level: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            if n.is_f64() {
                let x = n.as_f64().unwrap_or(f64::NAN);
                if x.is_finite() {
                    out.push_str(&float_repr(x));
                } else if x.is_nan() {
                    out.push_str("NaN");
                } else if x > 0.0 {
                    out.push_str("Infinity");
                } else {
                    out.push_str("-Infinity");
                }
            } else {
                out.push_str(&n.to_string());
            }
        }
        Value::String(s) => write_str(out, s, style.ensure_ascii),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item_sep);
                }
                newline(out, style, level + 1);
                write_value(out, item, style, level + 1);
            }
            newline(out, style, level);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item_sep);
                }
                newline(out, style, level + 1);
                write_str(out, k, style.ensure_ascii);
                out.push_str(style.key_sep);
                write_value(out, v, style, level + 1);
            }
            newline(out, style, level);
            out.push('}');
        }
    }
}

fn write_str(out: &mut String, s: &str, ensure_ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_python_dumps() {
        let v = json!({"email": "ä@x", "n": [1, 2.0, 1e16], "e": {}, "l": []});
        assert_eq!(
            compact(&v),
            r#"{"email":"ä@x","n":[1,2.0,1e+16],"e":{},"l":[]}"#
        );
        assert_eq!(
            dumps(&v, Style::COMPACT_ASCII),
            "{\"email\":\"\\u00e4@x\",\"n\":[1,2.0,1e+16],\"e\":{},\"l\":[]}"
        );
        assert_eq!(
            dumps(&json!([{"a": 1}]), Style::INDENT2),
            "[\n  {\n    \"a\": 1\n  }\n]"
        );
        assert_eq!(
            dumps(&json!({"a": [1, "😀"]}), Style::DEFAULT),
            "{\"a\": [1, \"\\ud83d\\ude00\"]}"
        );
        assert_eq!(
            dumps(&json!("\u{7f}\u{1}"), Style::COMPACT_ASCII),
            r#""\u007f\u0001""#
        );
        assert_eq!(compact(&json!("\u{7f}")), "\"\u{7f}\"");
    }
}
