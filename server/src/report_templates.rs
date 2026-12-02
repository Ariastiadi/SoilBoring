//! Client report templates by project type: the ordered section outline of each, where each
//! section's content comes from, the annex kinds and the extra references offered besides the
//! worksheet standards (port of `report_templates.py`).
//!
//! A section is (key, title, source). The source says what the print fills in from the project's
//! data next to the engineer's own text:
//!
//! * `text`: only the text written in the report;
//! * `project`: project, client, location and the extent of the boreholes;
//! * `scope`: quantities of work (boreholes, metres, SPT, samples, CPT, field and lab tests);
//! * `field`: the boreholes, CPT and other field work done;
//! * `cpt`: CPT results;
//! * `lab`: laboratory results per sample;
//! * `subsurface`: strata, SPT and groundwater per borehole;
//! * `parameters`: statistics of SPT N per soil class and of the laboratory results per test;
//! * `analyses:<type,...>`: engineering analyses of those types (`*` = all);
//! * `tests:<key,...>`: field worksheets and laboratory tests of those kinds (e.g. CBR,
//!   permeability).
//!
//! The outlines follow the usual content of a geotechnical investigation and design report
//! (SNI 8460:2017 geotechnical design requirements; EN 1997-2 ground investigation report;
//! FHWA-NHI-16-072, GEC 5); the company adapts titles and text per report.

use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::sheets;

/// key, title, source
pub type Section = (&'static str, &'static str, &'static str);

const EXEC: Section = ("summary", "Executive summary", "text");
const PROJECT: Section = ("project", "Project and site description", "project");
const SCOPE: Section = ("scope", "Scope of work and standards", "scope");
const FIELD: Section = ("field", "Field investigation", "field");
const CPT: Section = ("cpt", "Cone penetration tests (sondir)", "cpt");
const LAB: Section = ("lab", "Laboratory testing", "lab");
const SUBSURFACE: Section = (
    "subsurface",
    "Subsurface profile and groundwater",
    "subsurface",
);
const PARAMS: Section = ("parameters", "Design parameters", "parameters");
const BEARING: Section = (
    "bearing",
    "Bearing capacity",
    "analyses:bearing,bearing_table",
);
const SETTLEMENT: Section = ("settlement", "Settlement", "analyses:settlement");
const SEISMIC: Section = (
    "seismic",
    "Seismic site class and design spectrum",
    "analyses:site_class",
);
const LIQ: Section = (
    "liquefaction",
    "Liquefaction potential",
    "analyses:liquefaction",
);
const PILE: Section = ("pile", "Pile design", "analyses:pile");
const SLOPE: Section = ("slope", "Slope stability", "analyses:slope,slope_stability");
const RETAINING: Section = (
    "retaining",
    "Retaining structures",
    "analyses:retaining_wall,retaining",
);
const CBR: Section = (
    "subgrade",
    "Subgrade evaluation (CBR and compaction)",
    "tests:cbr_field,cbr_lab,compaction,dcp,sand_cone",
);
const PERM: Section = (
    "permeability",
    "Permeability and seepage",
    "tests:perm_falling,perm_constant,perm_rising,lugeon,permeability,permeability_lab",
);
const CHEM: Section = (
    "aggressiveness",
    "Soil and groundwater aggressiveness",
    "tests:chemical,ph,sulfate,chloride,organic_content,soil_chemistry,water_chemistry",
);
const LIMITS: Section = ("limitations", "Limitations", "text");

const fn text(key: &'static str, title: &'static str) -> Section {
    (key, title, "text")
}

/// `TEMPLATES`: key → (label, sections), in the Python order.
pub const TEMPLATES: &[(&str, &str, &[Section])] = &[
    (
        "building",
        "Building / high-rise",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            PARAMS,
            BEARING,
            SETTLEMENT,
            SEISMIC,
            LIQ,
            text("foundation", "Foundation recommendation"),
            text("excavation", "Excavation and dewatering"),
            PILE,
            text("monitoring", "Monitoring during construction"),
            LIMITS,
        ],
    ),
    (
        "bridge",
        "Bridge",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            PARAMS,
            SEISMIC,
            LIQ,
            text("scour", "River conditions and scour"),
            PILE,
            text(
                "lateral",
                "Lateral pile capacity and negative skin friction",
            ),
            BEARING,
            (
                "approach",
                "Approach embankment settlement",
                "analyses:settlement",
            ),
            text("foundation", "Foundation recommendation"),
            text("construction", "Construction considerations"),
            LIMITS,
        ],
    ),
    (
        "road",
        "Road / toll road",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            CBR,
            PARAMS,
            ("embankment", "Embankment settlement", "analyses:settlement"),
            SLOPE,
            text("soft_soil", "Soft soil treatment"),
            text("drainage", "Drainage"),
            text("pavement", "Pavement and subgrade recommendation"),
            LIMITS,
        ],
    ),
    (
        "port",
        "Port / marine structure",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            (
                "subsurface",
                "Seabed profile, tides and groundwater",
                "subsurface",
            ),
            PARAMS,
            SEISMIC,
            LIQ,
            PILE,
            text("lateral", "Lateral pile capacity and berthing loads"),
            RETAINING,
            SLOPE,
            (
                "reclamation",
                "Reclamation settlement",
                "analyses:settlement",
            ),
            CHEM,
            text("foundation", "Foundation recommendation"),
            LIMITS,
        ],
    ),
    (
        "dam",
        "Dam / embankment",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            PERM,
            PARAMS,
            SLOPE,
            text("seepage", "Seepage control"),
            SETTLEMENT,
            SEISMIC,
            LIQ,
            text("treatment", "Foundation treatment (grouting, cut-off)"),
            text("monitoring", "Instrumentation and monitoring"),
            LIMITS,
        ],
    ),
    (
        "railway",
        "Railway",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            PARAMS,
            CBR,
            SLOPE,
            ("embankment", "Embankment settlement", "analyses:settlement"),
            SEISMIC,
            LIQ,
            (
                "structures",
                "Foundations of bridges and stations",
                "analyses:pile,bearing,bearing_table",
            ),
            text("drainage", "Drainage"),
            text("recommendation", "Recommendations"),
            LIMITS,
        ],
    ),
    (
        "industrial",
        "Industrial plant",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            PARAMS,
            BEARING,
            SETTLEMENT,
            text("tanks", "Tank and heavy equipment foundations"),
            PILE,
            SEISMIC,
            LIQ,
            text("improvement", "Ground improvement"),
            CHEM,
            text("slab", "Floor slabs and subgrade modulus"),
            LIMITS,
        ],
    ),
    (
        "slope",
        "Slope / landslide",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            LAB,
            SUBSURFACE,
            text("groundwater", "Groundwater and piezometers"),
            PARAMS,
            (
                "stability",
                "Slope stability and back-analysis",
                "analyses:slope,slope_stability",
            ),
            text("stabilisation", "Stabilisation options"),
            text("drainage", "Surface and subsurface drainage"),
            text(
                "monitoring",
                "Monitoring (inclinometers, piezometers, survey points)",
            ),
            LIMITS,
        ],
    ),
    (
        "general",
        "General soil investigation",
        &[
            EXEC,
            PROJECT,
            SCOPE,
            FIELD,
            CPT,
            LAB,
            SUBSURFACE,
            PARAMS,
            ("analyses", "Engineering analyses", "analyses:*"),
            text("recommendations", "Recommendations"),
            LIMITS,
        ],
    ),
];

/// `TEMPLATES.get(key)`: (label, sections).
pub fn template(key: &str) -> Option<(&'static str, &'static [Section])> {
    TEMPLATES
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, label, sections)| (*label, *sections))
}

/// `TEMPLATE_OPTIONS`: `[(key, label)]`.
pub fn template_options() -> Vec<(&'static str, &'static str)> {
    TEMPLATES.iter().map(|(k, label, _)| (*k, *label)).collect()
}

/// Text put into the limitations section when the outline is applied (the engineer edits it).
pub const DEFAULT_TEXT: &[(&str, &str)] = &[(
    "limitations",
    "The findings apply to the test locations and the dates of the investigation. Ground conditions between \
     and beyond the test points can differ. The analyses are preliminary, are based on the parameters stated in \
     this report and must be checked by the design engineer of record. Groundwater levels vary with season and \
     construction. The company should be informed if conditions differ from those described.",
)];

fn default_text(key: &str) -> &'static str {
    DEFAULT_TEXT
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, t)| *t)
        .unwrap_or("")
}

pub const SOURCES: [&str; 8] = [
    "text",
    "project",
    "scope",
    "field",
    "cpt",
    "lab",
    "subsurface",
    "parameters",
];

/// Python's `str.isalnum()` (false for the empty string).
fn is_alnum(text: &str) -> bool {
    !text.is_empty() && text.chars().all(char::is_alphanumeric)
}

pub fn valid_source(source: &str) -> bool {
    if SOURCES.contains(&source) {
        return true;
    }
    let (kind, keys) = source.split_once(':').unwrap_or((source, ""));
    matches!(kind, "analyses" | "tests")
        && !keys.is_empty()
        && keys
            .split(',')
            .all(|k| is_alnum(&k.replace('_', "")) || k == "*")
}

/// The template's sections as report rows (title in English; the interface translates it).
/// Unknown templates give the general outline.
pub fn outline(template_key: &str) -> Vec<Value> {
    let sections = template(template_key)
        .or_else(|| template("general"))
        .map(|(_, s)| s)
        .unwrap_or(&[]);
    sections
        .iter()
        .map(|(key, title, source)| {
            json!({"key": key, "title": title, "source": source, "include": true, "text": default_text(key)})
        })
        .collect()
}

pub const ANNEX_KINDS: [(&str, &str); 8] = [
    ("borehole_log", "Borehole log"),
    ("cpt_plot", "CPT plot"),
    ("lab_sheet", "Laboratory test sheet"),
    ("field_sheet", "Field worksheet"),
    ("photos", "Photographs"),
    ("calibration", "Calibration certificate"),
    ("site_plan", "Site plan / test location map"),
    ("other", "Other document"),
];

/// References offered besides the standards of the worksheets (see sheets.rs).
pub const EXTRA_REFERENCES: [(&str, &str); 11] = [
    ("SNI 8460:2017", "Geotechnical design requirements"),
    (
        "SNI 2827:2008",
        "Field penetration test with the cone penetrometer (sondir)",
    ),
    (
        "SNI 2847:2019",
        "Structural concrete requirements for buildings",
    ),
    ("SNI 2833:2016", "Seismic design of bridges"),
    (
        "SNI 8064:2016",
        "Static slope stability analysis of embankment dams",
    ),
    (
        "ASTM D420",
        "Site characterization for engineering design and construction purposes",
    ),
    (
        "EN 1997-1:2004",
        "Eurocode 7: Geotechnical design – Part 1: General rules",
    ),
    (
        "EN 1997-2:2007",
        "Eurocode 7: Geotechnical design – Part 2: Ground investigation and testing",
    ),
    (
        "FHWA-NHI-16-072",
        "Geotechnical site characterization (GEC 5)",
    ),
    (
        "FHWA-NHI-16-009",
        "Drilled shafts: construction procedures and design methods (GEC 10)",
    ),
    (
        "FHWA-NHI-16-064",
        "Design and construction of driven pile foundations (GEC 12)",
    ),
];

/// Every standard of the worksheets plus the extra references, sorted by code.
pub fn reference_catalog() -> Vec<(String, String)> {
    let mut seen: IndexMap<String, String> = IndexMap::new();
    for sheet in sheets::all_sheets(None) {
        for std in &sheet.standards {
            let Some(parts) = std.as_array() else {
                continue;
            };
            let Some(code) = parts.first() else { continue };
            let title = parts.get(1).map(crate::py::str_of).unwrap_or_default();
            seen.entry(crate::py::str_of(code)).or_insert(title);
        }
    }
    for (code, title) in EXTRA_REFERENCES {
        seen.entry(code.to_string())
            .or_insert_with(|| title.to_string());
    }
    let mut out: Vec<(String, String)> = seen.into_iter().collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities;

    #[test]
    fn outlines() {
        let keys: Vec<&str> = TEMPLATES.iter().map(|t| t.0).collect();
        assert_eq!(
            keys,
            [
                "building",
                "bridge",
                "road",
                "port",
                "dam",
                "railway",
                "industrial",
                "slope",
                "general"
            ]
        );
        let building = outline("building");
        let titles: Vec<&str> = building
            .iter()
            .map(|s| s["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            titles[..3],
            [
                "Executive summary",
                "Project and site description",
                "Scope of work and standards"
            ]
        );
        let pos = |t: &str| titles.iter().position(|x| *x == t).unwrap();
        assert!(pos("Bearing capacity") < pos("Settlement"));
        assert!(pos("Settlement") < pos("Liquefaction potential"));
        assert!(pos("Liquefaction potential") < pos("Pile design"));
        assert_eq!(titles.last(), Some(&"Limitations"));
        let last = building.last().unwrap();
        assert!(last["text"]
            .as_str()
            .unwrap()
            .starts_with("The findings apply"));
        assert_eq!(building[0]["include"], true);
        assert_eq!(building[0]["text"], "");
        // Unknown templates fall back to the general outline.
        assert_eq!(outline("nope"), outline("general"));
        assert_eq!(outline("general").len(), 11);
    }

    #[test]
    fn sources() {
        for ok in [
            "text",
            "parameters",
            "analyses:*",
            "analyses:bearing,bearing_table",
            "tests:ph",
            "tests:é1",
        ] {
            assert!(valid_source(ok), "{ok}");
        }
        for bad in [
            "",
            "drop table",
            "analyses:",
            "analyses",
            "tests:a,,b",
            "tests:a b",
            "other:x",
            "analyses:a;b",
        ] {
            assert!(!valid_source(bad), "{bad}");
        }
        for (_, _, sections) in TEMPLATES {
            assert!(sections.iter().all(|s| valid_source(s.2)));
        }
    }

    #[test]
    fn references_match_the_entity_definition() {
        // The "references" options of project_reports were exported from reference_catalog().
        let entity = entities::get("project_reports").unwrap();
        let options = entity.field("references").unwrap().options.clone().unwrap();
        let exported: Vec<(String, String)> = options
            .iter()
            .map(|o| {
                (
                    o[0].as_str().unwrap().to_string(),
                    o[1].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(reference_catalog(), exported);
        assert!(exported
            .iter()
            .any(|(c, t)| c == "SNI 4153:2008" && t == "Standard penetration test (SPT) method"));
        let templates = entity.field("template").unwrap().options.clone().unwrap();
        let exported: Vec<(String, String)> = templates
            .iter()
            .map(|o| {
                (
                    o[0].as_str().unwrap().to_string(),
                    o[1].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let ours: Vec<(String, String)> = template_options()
            .into_iter()
            .map(|(a, b)| (a.into(), b.into()))
            .collect();
        assert_eq!(ours, exported);
        let annexes = entity.field("annexes").unwrap().fields.clone().unwrap();
        let kinds = annexes[0].option_values();
        assert_eq!(
            kinds,
            ANNEX_KINDS
                .iter()
                .map(|k| k.0.to_string())
                .collect::<Vec<_>>()
        );
    }
}
