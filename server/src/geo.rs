//! Coordinates: WGS84 latitude/longitude to and from UTM, and Google Earth (KML) files
//! (port of `geo.py`). Shared by the records engine (UTM of CPT and field points), the
//! coordinate tools and the worksheet calculations.

use serde_json::{json, Map, Value};

use crate::calcbase::{fmt_g, py_round};

const A: f64 = 6378137.0;
const F: f64 = 1.0 / 298.257223563;
const K0: f64 = 0.9996;
const E2: f64 = F * (2.0 - F);
const EP2: f64 = E2 / (1.0 - E2);

pub fn utm_zone(lat: f64, lon: f64) -> i64 {
    let mut zone = ((lon + 180.0) / 6.0).floor() as i64 + 1;
    // Norway and Svalbard exceptions do not matter for Indonesia but keep the standard rule.
    if (56.0..64.0).contains(&lat) && (3.0..12.0).contains(&lon) {
        zone = 32;
    }
    zone.clamp(1, 60)
}

/// Latitude/longitude (degrees) to UTM easting/northing (m):
/// `{"zone", "hemisphere", "easting", "northing"}`.
pub fn to_utm(lat: f64, lon: f64, zone: Option<i64>) -> Result<Map<String, Value>, String> {
    if !(-80.0..=84.0).contains(&lat) {
        return Err("Latitude must be between -80 and 84 for UTM".into());
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err("Longitude must be between -180 and 180".into());
    }
    let zone = zone.filter(|z| *z != 0).unwrap_or_else(|| utm_zone(lat, lon));
    let lon0 = (((zone - 1) * 6 - 180 + 3) as f64).to_radians();
    let (phi, lam) = (lat.to_radians(), lon.to_radians());
    let n = A / (1.0 - E2 * phi.sin().powi(2)).sqrt();
    let t = phi.tan().powi(2);
    let c = EP2 * phi.cos().powi(2);
    let a = phi.cos() * (lam - lon0);
    let (e4, e6) = (E2.powi(2), E2.powf(3.0));
    let m = A
        * ((1.0 - E2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * phi
            - (3.0 * E2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * phi).sin()
            + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * phi).sin()
            - (35.0 * e6 / 3072.0) * (6.0 * phi).sin());
    let easting = K0
        * n
        * (a + (1.0 - t + c) * a.powf(3.0) / 6.0 + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * EP2) * a.powf(5.0) / 120.0)
        + 500000.0;
    let mut northing = K0
        * (m + n
            * phi.tan()
            * (a * a / 2.0
                + (5.0 - t + 9.0 * c + 4.0 * c * c) * a.powf(4.0) / 24.0
                + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * EP2) * a.powf(6.0) / 720.0));
    let hemisphere = if lat >= 0.0 { "N" } else { "S" };
    if hemisphere == "S" {
        northing += 10000000.0;
    }
    let mut out = Map::new();
    out.insert("zone".into(), json!(zone));
    out.insert("hemisphere".into(), json!(hemisphere));
    out.insert("easting".into(), json!(py_round(easting, 3)));
    out.insert("northing".into(), json!(py_round(northing, 3)));
    Ok(out)
}

/// UTM easting/northing (m) to latitude/longitude (degrees), rounded to 8 decimals.
pub fn from_utm(easting: f64, northing: f64, zone: i64, hemisphere: &str) -> Result<(f64, f64), String> {
    if !(1..=60).contains(&zone) {
        return Err("UTM zone must be 1 to 60".into());
    }
    let x = easting - 500000.0;
    let y = northing - if hemisphere.to_uppercase().starts_with('S') { 10000000.0 } else { 0.0 };
    let lon0 = (((zone - 1) * 6 - 180 + 3) as f64).to_radians();
    let (e4, e6) = (E2.powi(2), E2.powf(3.0));
    let m = y / K0;
    let mu = m / (A * (1.0 - E2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0));
    let e1 = (1.0 - (1.0 - E2).sqrt()) / (1.0 + (1.0 - E2).sqrt());
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powf(3.0) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1.powi(2) / 16.0 - 55.0 * e1.powf(4.0) / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1.powf(3.0) / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1.powf(4.0) / 512.0) * (8.0 * mu).sin();
    let n1 = A / (1.0 - E2 * phi1.sin().powi(2)).sqrt();
    let t1 = phi1.tan().powi(2);
    let c1 = EP2 * phi1.cos().powi(2);
    let r1 = A * (1.0 - E2) / (1.0 - E2 * phi1.sin().powi(2)).powf(1.5);
    let d = x / (n1 * K0);
    let lat = phi1
        - (n1 * phi1.tan() / r1)
            * (d * d / 2.0 - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * EP2) * d.powf(4.0) / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * EP2 - 3.0 * c1 * c1) * d.powf(6.0) / 720.0);
    let lon = lon0
        + (d - (1.0 + 2.0 * t1 + c1) * d.powf(3.0) / 6.0
            + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * EP2 + 24.0 * t1 * t1) * d.powf(5.0) / 120.0)
            / phi1.cos();
    Ok((py_round(lat.to_degrees(), 8), py_round(lon.to_degrees(), 8)))
}

/// `-6.2 -> 6° 12' 0.00" S`
pub fn dms(value: f64, positive: &str, negative: &str) -> String {
    let sign = if value >= 0.0 { positive } else { negative };
    let v = value.abs();
    let mut d = v.trunc() as i64;
    let mut m = ((v - d as f64) * 60.0).trunc() as i64;
    let mut s = (v - d as f64 - m as f64 / 60.0) * 3600.0;
    if s >= 59.995 {
        s = 0.0;
        m += 1;
    }
    if m == 60 {
        m = 0;
        d += 1;
    }
    format!("{d}° {m}' {s:.2}\" {sign}")
}

/// UTM and degree-minute-second forms of a point, for display (`None` without both values or
/// outside the UTM range).
pub fn describe(lat: Option<&Value>, lon: Option<&Value>) -> Option<Map<String, Value>> {
    let as_float = |v: Option<&Value>| -> Option<f64> {
        match v? {
            Value::Null => None,
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => crate::calcbase::parse_py_float(s),
            _ => None,
        }
    };
    if matches!(lat, None | Some(Value::Null)) || matches!(lon, None | Some(Value::Null)) {
        return None;
    }
    let (lat, lon) = (as_float(lat)?, as_float(lon)?);
    let mut out = to_utm(lat, lon, None).ok()?;
    out.insert("dms".into(), json!(format!("{}, {}", dms(lat, "N", "S"), dms(lon, "E", "W"))));
    Some(out)
}

/// `xml.sax.saxutils.escape`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('>', "&gt;").replace('<', "&lt;")
}

/// One point of a KML file: name, latitude, longitude, elevation, folder, description.
pub type Point = (String, f64, f64, Option<f64>, String, String);

/// A KML document with one folder per kind of point (boreholes, CPT, ...).
pub fn kml(name: &str, points: &[Point]) -> String {
    let styles = [("Boreholes", "ff1f5f8b"), ("CPT / sondir", "ff00c4f5"), ("Field work", "ff3c9a2e")];
    let mut folders: indexmap::IndexMap<String, Vec<String>> = indexmap::IndexMap::new();
    for (pname, lat, lon, elev, folder, desc) in points {
        let alt = elev.map(|e| format!(",{}", fmt_g(e))).unwrap_or_default();
        let style = if styles.iter().any(|(k, _)| k == folder) {
            format!("#{}", folder.replace(' ', "_").replace('/', ""))
        } else {
            String::new()
        };
        let mut placemark = format!("<Placemark><name>{}</name>", escape(pname));
        if !style.is_empty() {
            placemark.push_str(&format!("<styleUrl>{style}</styleUrl>"));
        }
        if !desc.is_empty() {
            placemark.push_str(&format!("<description>{}</description>", escape(desc)));
        }
        placemark.push_str(&format!("<Point><coordinates>{lon:.8},{lat:.8}{alt}</coordinates></Point></Placemark>"));
        folders.entry(folder.clone()).or_default().push(placemark);
    }
    let style_xml: String = styles
        .iter()
        .map(|(k, v)| {
            format!(
                "<Style id=\"{}\"><IconStyle><color>{v}</color><scale>1.1</scale><Icon><href>http://maps.google.com/mapfiles/kml/shapes/placemark_circle.png</href></Icon></IconStyle></Style>",
                k.replace(' ', "_").replace('/', "")
            )
        })
        .collect();
    let body: String = folders
        .iter()
        .map(|(f, items)| format!("<Folder><name>{}</name>{}</Folder>", escape(f), items.concat()))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Document><name>{}</name>{style_xml}{body}</Document></kml>\n",
        escape(name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utm_round_trip_matches_python() {
        // Python: geo.to_utm(-6.176, 106.865) and geo.describe(-6.2, 106.8)
        let utm = to_utm(-6.176, 106.865, None).unwrap();
        assert_eq!(Value::Object(utm), json!({"zone": 48, "hemisphere": "S", "easting": 706367.173, "northing": 9316978.515}));
        assert_eq!(from_utm(706367.173, 9316978.515, 48, "S").unwrap(), (-6.176, 106.865));
        let north = to_utm(3.5, 98.6, None).unwrap();
        assert_eq!(Value::Object(north), json!({"zone": 47, "hemisphere": "N", "easting": 455572.12, "northing": 386869.457}));
        assert_eq!(from_utm(500000.0, 0.0, 1, "N").unwrap(), (0.0, -177.0));
        let described = describe(Some(&json!(-6.2)), Some(&json!(106.8))).unwrap();
        assert_eq!(described["easting"], json!(699163.391));
        assert_eq!(described["dms"], json!("6° 12' 0.00\" S, 106° 48' 0.00\" E"));
        assert_eq!(dms(-6.2, "N", "S"), "6° 12' 0.00\" S");
        assert!(to_utm(85.0, 0.0, None).is_err() && from_utm(0.0, 0.0, 61, "S").is_err());
        let text = kml("A & B", &[("P<1>".into(), -6.2, 106.8, Some(12.5), "Boreholes".into(), String::new())]);
        assert!(text.contains("<name>A &amp; B</name>") && text.contains("106.80000000,-6.20000000,12.5"));
    }
}
