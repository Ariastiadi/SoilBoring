//! What each kind of record holds and who may read and change it (port of `entities*.py`).
//!
//! `server/data/entities.json` is `entities.public_schema()` of the Python server: the same
//! definitions validate input here and are sent to the browser (`GET /api/schemas`).

use std::sync::OnceLock;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::fields::Entity;

const ENTITIES_JSON: &str = include_str!("../data/entities.json");

struct Defs {
    entities: IndexMap<String, Entity>,
    schema: Map<String, Value>,
}

fn defs() -> &'static Defs {
    static DEFS: OnceLock<Defs> = OnceLock::new();
    DEFS.get_or_init(|| {
        // The file is part of the build; a broken file is a build error caught by the tests.
        let schema: Map<String, Value> =
            serde_json::from_str(ENTITIES_JSON).expect("server/data/entities.json is valid JSON");
        let entities = schema
            .iter()
            .map(|(name, def)| {
                let entity: Entity = serde_json::from_value(def.clone())
                    .unwrap_or_else(|e| panic!("server/data/entities.json: entity {name}: {e}"));
                (name.clone(), entity)
            })
            .collect();
        Defs { entities, schema }
    })
}

/// Every record kind, in definition order (`ENTITIES`).
pub fn all() -> &'static IndexMap<String, Entity> {
    &defs().entities
}

/// One record kind by name.
pub fn get(name: &str) -> Option<&'static Entity> {
    defs().entities.get(name)
}

/// Definitions for the browser (`public_schema()`).
pub fn public_schema() -> Map<String, Value> {
    defs().schema.clone()
}

#[cfg(test)]
mod tests {
    #[test]
    fn definitions_load() {
        let all = super::all();
        assert!(all.len() >= 30);
        let projects = super::get("projects").unwrap();
        assert_eq!(projects.title, "name");
        assert!(projects.field("contract_value").unwrap().private);
        assert!(super::get("contracts").unwrap().workflow);
        assert_eq!(super::get("quotes").unwrap().number_prefix, "QUO");
    }
}
