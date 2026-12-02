//! Synthetic demo borehole logs (`soilboring seed-demo`), written to the log store
//! (`DATA_DIR/reports.csv`, or the database with `DATABASE_URL`).
//!
//! The data is random and only meant for trying the dashboards. It is deterministic for a given
//! seed, and the same seed gives the same logs as the earlier `scripts/seed_demo_data.py`: the
//! generator is Python's `random.Random` (MT19937 with Python's integer seeding, `random()`,
//! `choice`, `randint` and `uniform`), drawn in the same order.

use serde_json::{Map, Value};

use crate::{docstore, py, storage};

/// Default number of logs.
pub const DEFAULT_COUNT: u32 = 123;
/// Default seed.
pub const DEFAULT_SEED: i64 = 42;
/// Largest number of logs accepted.
pub const MAX_COUNT: u32 = 100_000;

// --------------------------------------------------------------------------- Python's random

const N: usize = 624;
const M: usize = 397;

/// Python's `random.Random`: the Mersenne Twister, seeded from an integer the way CPython does.
pub struct PyRandom {
    mt: [u32; N],
    index: usize,
}

impl PyRandom {
    /// `random.Random(seed)`: `init_by_array` over the 32-bit words of `abs(seed)`.
    pub fn new(seed: i64) -> Self {
        let mut n = seed.unsigned_abs();
        let mut key = Vec::new();
        while n > 0 {
            key.push((n & 0xffff_ffff) as u32);
            n >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut rng = PyRandom {
            mt: [0; N],
            index: N,
        };
        rng.init_by_array(&key);
        rng
    }

    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..N {
            let prev = self.mt[i - 1];
            self.mt[i] = 1_812_433_253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        self.index = N;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        self.init_genrand(19_650_218);
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..N.max(key.len()) {
            let prev = self.mt[i - 1];
            self.mt[i] = (self.mt[i] ^ (prev ^ (prev >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..N - 1 {
            let prev = self.mt[i - 1];
            self.mt[i] = (self.mt[i] ^ (prev ^ (prev >> 30)).wrapping_mul(1_566_083_941))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
        }
        self.mt[0] = 0x8000_0000;
    }

    fn next_u32(&mut self) -> u32 {
        const UPPER: u32 = 0x8000_0000;
        const LOWER: u32 = 0x7fff_ffff;
        const MATRIX_A: u32 = 0x9908_b0df;
        if self.index >= N {
            for k in 0..N {
                let y = (self.mt[k] & UPPER) | (self.mt[(k + 1) % N] & LOWER);
                let mag = if y & 1 == 1 { MATRIX_A } else { 0 };
                self.mt[k] = self.mt[(k + M) % N] ^ (y >> 1) ^ mag;
            }
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    /// `random()`: a float in [0, 1) from 53 random bits.
    pub fn random(&mut self) -> f64 {
        let a = f64::from(self.next_u32() >> 5);
        let b = f64::from(self.next_u32() >> 6);
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// `getrandbits(k)` for 1 <= k <= 32.
    fn getrandbits(&mut self, k: u32) -> u32 {
        self.next_u32() >> (32 - k)
    }

    /// `_randbelow(n)`: uniform in [0, n), by rejection on `n.bit_length()` bits.
    fn randbelow(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let k = 32 - n.leading_zeros();
        loop {
            let r = self.getrandbits(k);
            if r < n {
                return r;
            }
        }
    }

    /// `choice(seq)`.
    pub fn choice<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.randbelow(items.len() as u32) as usize]
    }

    /// `randint(a, b)`: both ends included.
    pub fn randint(&mut self, a: i64, b: i64) -> i64 {
        a + i64::from(self.randbelow((b - a + 1) as u32))
    }

    /// `uniform(a, b)`.
    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }
}

// --------------------------------------------------------------------------- the demo logs

const PROJECTS: [(&str, &[&str]); 4] = [
    ("Proyek Jalan Layang Timur", &["Zona A", "Zona B", "Zona C"]),
    ("Gedung Perkantoran Sudirman", &["Blok 1", "Blok 2"]),
    (
        "Jembatan Kali Ciliwung",
        &["Abutment Utara", "Abutment Selatan", "Pilar P1"],
    ),
    (
        "Reklamasi Pelabuhan Tanjung",
        &["Dermaga 1", "Dermaga 2", "Area Timbunan"],
    ),
];
const METHODS: [&str; 4] = [
    "Wash Boring + SPT",
    "Rotary Wash + SPT",
    "Hollow Stem Auger",
    "Coring + SPT",
];
const CONTRACTORS: [&str; 3] = ["PT GeoBore", "PT Tanah Mandiri", "CV Bor Nusantara"];
const RIGS: [&str; 3] = [
    "Rig 01 (rotary, hydraulic feed)",
    "Rig 02 (rotary, hydraulic feed)",
    "Rig 03 (wireline coring)",
];
/// Wireline core size and its nominal hole diameter (mm).
const CORE_HOLES: [(&str, i64); 3] = [("NQ", 76), ("HQ", 96), ("PQ", 123)];
const GEOLOGISTS: [&str; 4] = ["R. Santoso", "A. Wijaya", "D. Pratama", "S. Lestari"];
/// USCS class, description and the range of the average SPT N60.
const SOILS: [(&str, &str, (i64, i64)); 7] = [
    ("CL", "Lempung berlanau, lunak sampai teguh", (4, 14)),
    ("ML", "Lanau lempungan, teguh", (6, 18)),
    ("SM", "Pasir berlanau, lepas sampai padat sedang", (10, 30)),
    ("SC", "Pasir lempungan, padat sedang", (12, 32)),
    ("GC", "Kerikil lempungan, padat", (25, 50)),
    ("SP", "Pasir bergradasi buruk, lepas", (8, 24)),
    ("SW", "Pasir bergradasi baik, padat sedang", (15, 35)),
];
const REMARKS: [&str; 6] = [
    "",
    "",
    "Muka air tanah naik setelah hujan",
    "Casing tersangkut pada kedalaman 12 m",
    "Traffic control diperlukan",
    "Lapisan lunak, perlu perhatian pondasi",
];
const TARGETS: [i64; 6] = [15, 20, 25, 30, 35, 40];
/// Final depth minus target depth; the first three are Python ints (the depth stays an int).
const OVERRUNS: [Option<f64>; 6] = [None, None, None, Some(-1.5), Some(-3.0), Some(1.5)];

/// The demo logs, sorted by start date (stable, like Python's `list.sort`).
pub fn build_rows(count: u32, seed: i64) -> Vec<Map<String, Value>> {
    let mut rng = PyRandom::new(seed);
    // Separate generator for the rig/core fields, so older seeds give the same logs as before.
    let mut extra = PyRandom::new(seed.wrapping_add(1));
    let first = chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap_or_default();
    let mut rows = Vec::with_capacity(count as usize);
    for index in 1..=count {
        let (project, sites) = *rng.choice(&PROJECTS);
        let site = *rng.choice(sites);
        let start = first + chrono::Duration::days(rng.randint(0, 360));
        let end = start + chrono::Duration::days(rng.randint(0, 2));
        let target = *rng.choice(&TARGETS);
        let final_depth = match *rng.choice(&OVERRUNS) {
            None => target.to_string(),
            Some(delta) => py::float_repr(target as f64 + delta),
        };
        let (uscs, description, (spt_low, spt_high)) = *rng.choice(&SOILS);
        let has_water = rng.random() < 0.75;
        let method = *rng.choice(&METHODS);
        let diameter = *rng.choice(&[100i64, 150]);
        let core = if method == "Coring + SPT" {
            Some(*extra.choice(&CORE_HOLES))
        } else {
            None
        };
        let latitude = format!("{:.5}", -6.1 - rng.random() * 0.2);
        let longitude = format!("{:.5}", 106.7 + rng.random() * 0.25);
        let elevation = format!("{:.1}", rng.uniform(1.0, 25.0));
        let rig = match core {
            Some(_) => RIGS[2],
            None => *extra.choice(&RIGS[..2]),
        };
        let casing = *rng.choice(&[76i64, 100]);
        let groundwater = if has_water {
            format!("{:.1}", rng.uniform(0.8, 6.5))
        } else {
            String::new()
        };
        let spt = rng.randint(spt_low, spt_high);
        let contractor = *rng.choice(&CONTRACTORS);
        let geologist = *rng.choice(&GEOLOGISTS);
        let remarks = *rng.choice(&REMARKS);
        let cells: [(&str, String); 24] = [
            ("BoreholeID", format!("BH-2024-{index:03}")),
            ("ProjectName", project.into()),
            ("SiteName", site.into()),
            ("Latitude", latitude),
            ("Longitude", longitude),
            ("GroundElevation_mRL", elevation),
            ("StartDate", start.format("%Y-%m-%d").to_string()),
            ("EndDate", end.format("%Y-%m-%d").to_string()),
            ("DrillingMethod", method.into()),
            ("DrillRig", rig.into()),
            ("CoreSize", core.map(|c| c.0).unwrap_or("").into()),
            (
                "BoreholeDiameter_mm",
                core.map_or(diameter, |c| c.1).to_string(),
            ),
            ("TargetDepth_m", target.to_string()),
            ("FinalDepth_m", final_depth),
            ("CasingInstalled_mm", casing.to_string()),
            ("GroundwaterDepth_m", groundwater),
            (
                "GroundwaterEncountered",
                if has_water { "True" } else { "False" }.into(),
            ),
            ("SoilDescription", description.into()),
            ("USCS_Class", uscs.into()),
            ("Avg_SPT_N60", spt.to_string()),
            ("Contractor", contractor.into()),
            ("LoggingGeologist", geologist.into()),
            ("Remarks", remarks.into()),
            ("SubmittedBy", "demo@example.com".into()),
        ];
        rows.push(
            cells
                .into_iter()
                .map(|(k, v)| (k.to_string(), Value::String(v)))
                .collect::<Map<String, Value>>(),
        );
    }
    rows.sort_by(|a, b| py::str_of(&a["StartDate"]).cmp(&py::str_of(&b["StartDate"])));
    rows
}

/// Where the logs are kept, for messages.
pub fn store_label() -> String {
    if docstore::use_database() {
        "the database (DATABASE_URL)".to_string()
    } else {
        docstore::path_for(storage::DOC)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| storage::DOC.to_string())
    }
}

/// True when a log store already exists (even an empty one).
pub fn logs_exist() -> crate::error::AppResult<bool> {
    Ok(docstore::read_text(storage::DOC)?.is_some())
}

/// Replaces the whole log store with the demo logs.
pub fn write(count: u32, seed: i64) -> crate::error::AppResult<()> {
    storage::write_reports(&build_rows(count, seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// First outputs of CPython's `random.Random(42)` and `random.Random(0)`.
    #[test]
    fn matches_python_random() {
        let mut r = PyRandom::new(42);
        assert_eq!(r.random(), 0.6394267984578837);
        assert_eq!(r.random(), 0.025010755222666936);
        assert_eq!(r.random(), 0.27502931836911926);
        let mut r = PyRandom::new(0);
        assert_eq!(r.random(), 0.8444218515250481);
        // Python seeds with abs(seed).
        let mut r = PyRandom::new(-42);
        assert_eq!(r.random(), 0.6394267984578837);
    }

    #[test]
    fn python_choice_and_randint() {
        // random.Random(42): [r.randint(0, 360) for _ in range(5)], then r.choice("abcdefg").
        let mut r = PyRandom::new(42);
        let ints: Vec<i64> = (0..5).map(|_| r.randint(0, 360)).collect();
        assert_eq!(ints, vec![327, 57, 12, 140, 125]);
        let letters = ['a', 'b', 'c', 'd', 'e', 'f', 'g'];
        assert_eq!(*r.choice(&letters), 'b');
    }

    /// The first logs of the default seed, as the earlier script wrote them.
    #[test]
    fn default_seed_gives_the_known_logs() {
        let rows = build_rows(DEFAULT_COUNT, DEFAULT_SEED);
        assert_eq!(rows.len(), 123);
        let csv = storage::render_csv(&rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            lines[1],
            "BH-2024-115,Jembatan Kali Ciliwung,Abutment Utara,-6.19087,106.86033,13.6,2024-01-05,2024-01-06,Hollow Stem Auger,\"Rig 01 (rotary, hydraulic feed)\",,150,35,32.0,76,,False,\"Lempung berlanau, lunak sampai teguh\",CL,12,PT Tanah Mandiri,D. Pratama,,demo@example.com"
        );
        assert_eq!(
            lines[2],
            "BH-2024-037,Jembatan Kali Ciliwung,Pilar P1,-6.23812,106.86148,12.8,2024-01-06,2024-01-08,Coring + SPT,Rig 03 (wireline coring),HQ,96,20,20,76,1.3,True,\"Lanau lempungan, teguh\",ML,9,PT Tanah Mandiri,A. Wijaya,Muka air tanah naik setelah hujan,demo@example.com"
        );
    }
}
