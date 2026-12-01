//! Field and entity definitions shared by the record kinds and the worksheets (port of the
//! dataclasses in `fields.py`). The definitions themselves are data: `server/data/entities.json`
//! and `server/data/sheets.json`, exported from the Python modules by `server/tools/export_defs.py`.

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

pub const ALL_ROLES: [&str; 5] = ["admin", "manager", "general", "lab", "finance"];
pub const COMMERCIAL: [&str; 3] = ["admin", "manager", "finance"];

/// One field of a record or a worksheet (`fields.F`).
#[derive(Debug, Clone, Deserialize)]
pub struct F {
    pub name: String,
    /// text, longtext, number, int, money, percent, date, select, multiselect, ref, user, email,
    /// bool, items, files, json
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub required: bool,
    /// `[[value, label]]` or `[[value, label, group]]`.
    #[serde(default)]
    pub options: Option<Vec<Value>>,
    /// Show only options whose group equals this field's value.
    #[serde(default)]
    pub options_filter: Option<String>,
    /// Entity name for type "ref".
    #[serde(default, rename = "ref")]
    pub ref_entity: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default = "default_maxlen")]
    pub maxlen: usize,
    #[serde(default)]
    pub help: String,
    /// Sub-fields for "items".
    #[serde(default)]
    pub fields: Option<Vec<F>>,
    #[serde(default = "default_max_items")]
    pub max_items: usize,
    #[serde(default)]
    pub list: bool,
    /// Computed by the server.
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub default: Value,
    /// For "json": which field picks the variant.
    #[serde(default)]
    pub variants_by: Option<String>,
    #[serde(default)]
    pub variants: Option<IndexMap<String, Vec<F>>>,
    #[serde(default)]
    pub section: String,
    /// Only shown to admin, manager and finance.
    #[serde(default)]
    pub private: bool,
}

fn default_maxlen() -> usize {
    200
}

fn default_max_items() -> usize {
    200
}

impl F {
    /// `[str(o[0]) for o in f.options]`.
    pub fn option_values(&self) -> Vec<String> {
        self.options
            .iter()
            .flatten()
            .filter_map(|o| o.as_array().and_then(|a| a.first()).map(crate::py::str_of))
            .collect()
    }
}

/// One kind of record (`fields.Entity`).
#[derive(Debug, Clone, Deserialize)]
pub struct Entity {
    pub name: String,
    pub label: String,
    pub label_one: String,
    pub fields: Vec<F>,
    /// Field used as the record's title.
    pub title: String,
    pub read: Vec<String>,
    pub write: Vec<String>,
    /// Roles that may change only records they created.
    #[serde(default)]
    pub own_write: Vec<String>,
    /// Automatic numbers such as INV-2026-001.
    #[serde(default)]
    pub number_prefix: String,
    #[serde(default)]
    pub number_field: String,
    #[serde(default)]
    pub singleton: bool,
    #[serde(default)]
    pub group: String,
    pub sort: String,
    /// Approval flow: draft → submitted → reviewed → approved.
    #[serde(default)]
    pub workflow: bool,
    pub reviewers: Vec<String>,
    pub approvers: Vec<String>,
    /// Roles that see only their own records: created by them, or naming them in owner_field.
    #[serde(default)]
    pub own_read: Vec<String>,
    #[serde(default)]
    pub owner_field: String,
}

impl Entity {
    pub fn field(&self, name: &str) -> Option<&F> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn reads(&self, role: &str) -> bool {
        self.read.iter().any(|r| r == role)
    }

    pub fn writes(&self, role: &str) -> bool {
        self.write.iter().any(|r| r == role)
    }

    pub fn reviews(&self, role: &str) -> bool {
        self.reviewers.iter().any(|r| r == role)
    }

    pub fn approves(&self, role: &str) -> bool {
        self.approvers.iter().any(|r| r == role)
    }
}
