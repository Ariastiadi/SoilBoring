//! Coordinates: WGS84 latitude/longitude to and from UTM, and Google Earth (KML) files
//! (port of `backend/app/geo.py`).
//!
//! The conversions return `Err` with the text of Python's `ValueError` for input outside the
//! valid range ("Latitude must be between -80 and 84 for UTM", ...), so callers can show it or
//! replace it with their own message as the Python callers do.

use serde_json::{json, Value};

use crate::calc::py;
use crate::calcbase::{fmt_g, py_round, CalcError, CalcResult};

// WGS84
const A: f64 = 6378137.0;
const F: f64 = 1.0 / 298.257223563;
const K0: f64 = 0.9996;

fn e2() -> f64 {
    F * (2.0 - F)
}

fn ep2() -> f64 {
    let e2 = e2();
    e2 / (1.0 - e2)
}

/// A point in UTM.
#[derive(Debug, Clone, PartialEq)]
pub struct Utm {
    pub zone: i64,
    /// "N" or "S".
    pub hemisphere: &'static str,
    /// Metres, rounded to 3 decimals.
    pub easting: f64,
    /// Metres, rounded to 3 decimals.
    pub northing: f64,
}

impl Utm {
    /// The Python dict `{"zone", "hemisphere", "easting", "northing"}`.
    pub fn to_value(&self) -> Value {
        json!({"zone": self.zone, "hemisphere": self.hemisphere, "easting": self.easting, "northing": self.northing})
    }
}

/// Latitude and longitude in degrees, rounded to 8 decimals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatLon {
    pub latitude: f64,
    pub longitude: f64,
}

/// The UTM zone of a point (with the Norway exception of the standard rule).
pub fn utm_zone(lat: f64, lon: f64) -> i64 {
    let mut zone = py::floordiv(lon + 180.0, 6.0).map_or(0, |q| q as i64) + 1;
    if (56.0..64.0).contains(&lat) && (3.0..12.0).contains(&lon) {
        zone = 32;
    }
    zone.clamp(1, 60)
}

fn central_meridian(zone: i64) -> f64 {
    (((zone as f64) - 1.0) * 6.0 - 180.0 + 3.0).to_radians()
}

/// Latitude/longitude (degrees) to UTM easting/northing (m); `zone` forces the zone
/// (`None` or 0: the zone of the point).
pub fn to_utm(lat: f64, lon: f64, zone: Option<i64>) -> CalcResult<Utm> {
    if !(-80.0..=84.0).contains(&lat) {
        return Err(CalcError::new(
            "Latitude must be between -80 and 84 for UTM",
        ));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(CalcError::new("Longitude must be between -180 and 180"));
    }
    let zone = match zone {
        Some(z) if z != 0 => z,
        _ => utm_zone(lat, lon),
    };
    let (e2, ep2) = (e2(), ep2());
    let lon0 = central_meridian(zone);
    let phi = lat.to_radians();
    let lam = lon.to_radians();
    let n = A / (1.0 - e2 * phi.sin().powf(2.0)).sqrt();
    let t = phi.tan().powf(2.0);
    let c = ep2 * phi.cos().powf(2.0);
    let a = phi.cos() * (lam - lon0);
    let e4 = e2.powf(2.0);
    let e6 = e2.powf(3.0);
    let m = A
        * ((1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * phi
            - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * phi).sin()
            + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * phi).sin()
            - (35.0 * e6 / 3072.0) * (6.0 * phi).sin());
    let a3 = py::pow(a, 3.0)?;
    let a4 = py::pow(a, 4.0)?;
    let a5 = py::pow(a, 5.0)?;
    let a6 = py::pow(a, 6.0)?;
    let easting = K0
        * n
        * (a + (1.0 - t + c) * a3 / 6.0
            + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * ep2) * a5 / 120.0)
        + 500000.0;
    let mut northing = K0
        * (m + n
            * phi.tan()
            * (a * a / 2.0
                + (5.0 - t + 9.0 * c + 4.0 * c * c) * a4 / 24.0
                + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * ep2) * a6 / 720.0));
    let hemisphere = if lat >= 0.0 { "N" } else { "S" };
    if hemisphere == "S" {
        northing += 10000000.0;
    }
    Ok(Utm {
        zone,
        hemisphere,
        easting: py_round(easting, 3),
        northing: py_round(northing, 3),
    })
}

/// UTM easting/northing (m) to latitude/longitude (degrees). A hemisphere starting with "S"
/// (any case) is south.
pub fn from_utm(easting: f64, northing: f64, zone: i64, hemisphere: &str) -> CalcResult<LatLon> {
    if !(1..=60).contains(&zone) {
        return Err(CalcError::new("UTM zone must be 1 to 60"));
    }
    let (e2, ep2) = (e2(), ep2());
    let x = easting - 500000.0;
    let south = hemisphere.to_uppercase().starts_with('S');
    let y = northing - if south { 10000000.0 } else { 0.0 };
    let lon0 = central_meridian(zone);
    let e4 = e2.powf(2.0);
    let e6 = e2.powf(3.0);
    let m = y / K0;
    let mu = m / (A * (1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0));
    let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powf(3.0) / 32.0) * py::sin(2.0 * mu)?
        + (21.0 * e1.powf(2.0) / 16.0 - 55.0 * e1.powf(4.0) / 32.0) * py::sin(4.0 * mu)?
        + (151.0 * e1.powf(3.0) / 96.0) * py::sin(6.0 * mu)?
        + (1097.0 * e1.powf(4.0) / 512.0) * py::sin(8.0 * mu)?;
    let s2 = py::sin(phi1)?.powf(2.0);
    let n1 = A / py::sqrt(1.0 - e2 * s2)?;
    let t1 = py::tan(phi1)?.powf(2.0);
    let c1 = ep2 * py::cos(phi1)?.powf(2.0);
    let r1 = A * (1.0 - e2) / py::pow(1.0 - e2 * s2, 1.5)?;
    let d = x / (n1 * K0);
    let d3 = py::pow(d, 3.0)?;
    let d4 = py::pow(d, 4.0)?;
    let d5 = py::pow(d, 5.0)?;
    let d6 = py::pow(d, 6.0)?;
    let lat = phi1
        - (n1 * phi1.tan() / r1)
            * (d * d / 2.0 - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d4 / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1)
                    * d6
                    / 720.0);
    let lon = lon0
        + (d - (1.0 + 2.0 * t1 + c1) * d3 / 6.0
            + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1) * d5
                / 120.0)
            / phi1.cos();
    Ok(LatLon {
        latitude: py_round(lat.to_degrees(), 8),
        longitude: py_round(lon.to_degrees(), 8),
    })
}

/// Degrees, minutes and seconds: `-6.2` → `6° 12' 0.00" S`.
pub fn dms(value: f64, positive: &str, negative: &str) -> String {
    let sign = if value >= 0.0 { positive } else { negative };
    let v = value.abs();
    // whole degrees and minutes are Python ints of any size, kept as integral floats
    let mut d = v.trunc();
    let mut m = ((v - d) * 60.0).trunc();
    let mut s = (v - d - m / 60.0) * 3600.0;
    if s >= 59.995 {
        s = 0.0;
        m += 1.0;
    }
    if m == 60.0 {
        m = 0.0;
        d += 1.0;
    }
    format!(
        "{}° {}' {}\" {sign}",
        py::int_text(d),
        py::int_text(m),
        py::fixed(s, 2)
    )
}

/// UTM and degree-minute-second forms of a point, for display: the Python dict
/// `{"zone", "hemisphere", "easting", "northing", "dms"}`, or `None` when either coordinate is
/// missing, not a number or outside the UTM range.
pub fn describe(lat: Option<&Value>, lon: Option<&Value>) -> Option<Value> {
    let (lat, lon) = (lat?, lon?);
    if lat.is_null() || lon.is_null() {
        return None;
    }
    let lat = py::to_float(lat).ok()?;
    let lon = py::to_float(lon).ok()?;
    let utm = to_utm(lat, lon, None).ok()?;
    let mut out = utm.to_value();
    if let Value::Object(map) = &mut out {
        map.insert(
            "dms".into(),
            Value::String(format!("{}, {}", dms(lat, "N", "S"), dms(lon, "E", "W"))),
        );
    }
    Some(out)
}

/// One placemark of a KML file.
#[derive(Debug, Clone, PartialEq)]
pub struct KmlPoint {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub elevation: Option<f64>,
    /// Folder (kind of point): "Boreholes", "CPT / sondir", "Field work" have their own style.
    pub folder: String,
    pub description: String,
}

/// `xml.sax.saxutils.escape`.
pub fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

const KML_STYLES: [(&str, &str); 3] = [
    ("Boreholes", "ff1f5f8b"),
    ("CPT / sondir", "ff00c4f5"),
    ("Field work", "ff3c9a2e"),
];

fn style_id(folder: &str) -> String {
    folder.replace(' ', "_").replace('/', "")
}

/// A KML document with one folder per kind of point (boreholes, CPT, ...), in the order the
/// folders first appear.
pub fn kml(name: &str, points: &[KmlPoint]) -> String {
    let mut folders: Vec<(String, Vec<String>)> = Vec::new();
    for p in points {
        let alt = p
            .elevation
            .map(|e| format!(",{}", fmt_g(e)))
            .unwrap_or_default();
        let style = if KML_STYLES.iter().any(|(k, _)| *k == p.folder) {
            format!("#{}", style_id(&p.folder))
        } else {
            String::new()
        };
        let mut mark = format!("<Placemark><name>{}</name>", xml_escape(&p.name));
        if !style.is_empty() {
            mark.push_str(&format!("<styleUrl>{style}</styleUrl>"));
        }
        if !p.description.is_empty() {
            mark.push_str(&format!(
                "<description>{}</description>",
                xml_escape(&p.description)
            ));
        }
        mark.push_str(&format!(
            "<Point><coordinates>{},{}{alt}</coordinates></Point></Placemark>",
            py::fixed(p.lon, 8),
            py::fixed(p.lat, 8)
        ));
        match folders.iter_mut().find(|(f, _)| *f == p.folder) {
            Some((_, items)) => items.push(mark),
            None => folders.push((p.folder.clone(), vec![mark])),
        }
    }
    let style_xml: String = KML_STYLES
        .iter()
        .map(|(k, v)| {
            format!(
                "<Style id=\"{}\"><IconStyle><color>{v}</color><scale>1.1</scale>\
                 <Icon><href>http://maps.google.com/mapfiles/kml/shapes/placemark_circle.png</href></Icon></IconStyle></Style>",
                style_id(k)
            )
        })
        .collect();
    let body: String = folders
        .iter()
        .map(|(f, items)| {
            format!(
                "<Folder><name>{}</name>{}</Folder>",
                xml_escape(f),
                items.concat()
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Document>\
         <name>{}</name>{style_xml}{body}</Document></kml>\n",
        xml_escape(name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of tests/test_tools.py::test_utm_round_trip_and_known_point
    #[test]
    fn utm_round_trip_and_known_point() {
        let u = to_utm(-6.2, 106.8, None).unwrap();
        assert_eq!(u.zone, 48);
        assert_eq!(u.hemisphere, "S");
        assert!((u.easting - 699163.4).abs() < 1.0 && (u.northing - 9314349.0).abs() < 1.0);
        let back = from_utm(u.easting, u.northing, 48, "S").unwrap();
        assert!((back.latitude + 6.2).abs() < 1e-7 && (back.longitude - 106.8).abs() < 1e-7);
        assert_eq!(utm_zone(-7.25, 112.75), 49);
        assert!(to_utm(-85.0, 100.0, None).is_err());
        let d = describe(Some(&json!(-6.2)), Some(&json!(106.8))).unwrap();
        assert!(d["dms"].as_str().unwrap().contains("6° 12' 0.00\" S"));
    }

    // Port of tests/test_tools.py::test_kml_escapes_names
    #[test]
    fn kml_escapes_names() {
        let text = kml(
            "P & Q",
            &[KmlPoint {
                name: "BH-<1>".into(),
                lat: -6.2,
                lon: 106.8,
                elevation: Some(12.0),
                folder: "Boreholes".into(),
                description: "a & b".into(),
            }],
        );
        assert!(text.contains("BH-&lt;1&gt;"));
        assert!(text.contains("106.80000000,-6.20000000,12"));
        assert!(text.contains("P &amp; Q"));
    }

    #[test]
    fn describe_rejects_bad_input() {
        assert!(describe(None, Some(&json!(1))).is_none());
        assert!(describe(Some(&json!("abc")), Some(&json!(1))).is_none());
        assert!(describe(Some(&json!("1,5")), Some(&json!(1))).is_none());
        assert!(describe(Some(&json!(-85)), Some(&json!(1))).is_none());
        assert!(describe(Some(&json!("-6.2")), Some(&json!(106.8))).is_some());
    }
}
