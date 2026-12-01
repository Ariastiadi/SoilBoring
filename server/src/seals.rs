//! Integrity seal of issued documents: approved client reports and authorised laboratory results
//! (port of `seals.py`).
//!
//! At issue the document's content is written as canonical JSON (keys sorted, no spaces, UTF-8,
//! no NaN) together with what was issued, by whom and when, and hashed with SHA-256 (FIPS 180-4).
//! The seal keeps that content, so the hash can be checked again later, and a short code (the
//! first 12 hex digits, grouped as XXXX-XXXX-XXXX) printed with a QR code on the document.
//!
//! The canonical text is byte for byte Python's
//! `json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False)`,
//! so seals issued by either server verify on the other.
//!
//! Anyone can open `/verify/<code or hash>` without signing in: it shows only the kind of
//! document, its number and title, the project, the issuing company, the date and whether it is
//! valid, superseded by a newer issue, or revoked (withdrawn). No technical data is shown.
//!
//! Documents: `seal/<hash>.json` (the seal), `seal-code/<CODE>` (code -> hash) and
//! `seal-family/<entity>/<family>.json` (the hashes issued for one document, oldest first).

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};
use crate::pyjson::{self, Style};
use crate::{docstore, py};

pub const LOCK: &str = "seals";
pub const STATUSES: [&str; 3] = ["valid", "superseded", "revoked"];

/// One seal document (a JSON object; key order is kept).
pub type Seal = Map<String, Value>;

/// The facts printed with a seal: number, title, project and issuer.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub number: Value,
    pub title: Value,
    pub project: Value,
    pub issuer: Value,
}

/// `^[a-f0-9]{64}$`.
fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `^[A-F0-9]{12,16}$`.
fn is_code(text: &str) -> bool {
    (12..=16).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// `^[A-Za-z0-9_-]{1,64}$`.
fn is_safe(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A copy of `value` with the keys of every object sorted (Python's `sort_keys=True` compares
/// `str` keys by code point, which is the byte order of their UTF-8 text).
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

/// Canonical JSON: sorted keys, compact separators, UTF-8 text. A JSON value cannot hold
/// NaN/Infinity, which Python refuses here.
pub fn canonical(value: &Value) -> String {
    pyjson::dumps(&sorted(value), Style::COMPACT)
}

/// SHA-256 of the canonical JSON, as 64 lowercase hex digits.
pub fn digest(value: &Value) -> String {
    hex(&Sha256::digest(canonical(value).as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `XXXX-XXXX-XXXX`.
pub fn format_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

fn now() -> String {
    py::utc_now_iso_seconds()
}

fn seal_doc(hash: &str) -> String {
    format!("seal/{hash}.json")
}

fn family_doc(entity: &str, family: &str) -> AppResult<String> {
    if !is_safe(entity) || !is_safe(family) {
        return Err(AppError::Invalid("invalid seal family".into()));
    }
    Ok(format!("seal-family/{entity}/{family}.json"))
}

fn read(hash: &str) -> AppResult<Option<Seal>> {
    if !is_hash(hash) {
        return Ok(None);
    }
    let Some(text) = docstore::read_text(&seal_doc(hash))?.filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    match serde_json::from_str::<Value>(&text)? {
        Value::Object(seal) => Ok(Some(seal)),
        // Python would fail on `.get` of a non-object; such a document is not a seal.
        _ => Err(AppError::internal(format!("seal {hash} is not an object"))),
    }
}

fn write(seal: &Seal) -> AppResult<()> {
    let hash = str_key(seal, "hash");
    docstore::write_text(
        &seal_doc(&hash),
        &pyjson::compact(&Value::Object(seal.clone())),
        false,
    )?;
    Ok(())
}

fn str_key(map: &Map<String, Value>, key: &str) -> String {
    map.get(key).map(py::str_of).unwrap_or_default()
}

/// `seal.get(key, "")`.
fn get_or_empty(map: &Map<String, Value>, key: &str) -> Value {
    map.get(key).cloned().unwrap_or_else(|| json!(""))
}

fn family_hashes(entity: &str, family_id: &str) -> AppResult<Vec<Value>> {
    let text = docstore::read_text(&family_doc(entity, family_id)?)?.unwrap_or_default();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str::<Value>(&text)? {
        Value::Array(items) => Ok(items),
        _ => Err(AppError::internal("seal family is not a list")),
    }
}

/// Seals issued for one document, oldest first.
pub fn family(entity: &str, family_id: &str) -> AppResult<Vec<Seal>> {
    let mut out = Vec::new();
    for hash in family_hashes(entity, family_id)? {
        if let Some(seal) = read(hash.as_str().unwrap_or(""))?.filter(|s| !s.is_empty()) {
            out.push(seal);
        }
    }
    Ok(out)
}

/// The same data with NaN/Infinity replaced by None (canonical JSON refuses them). A
/// `serde_json::Value` cannot hold a non-finite number (`json!(f64::NAN)` is `null`), so the
/// data is already finite; object keys are already text.
pub fn finite(value: &Value) -> Value {
    value.clone()
}

/// Seals the content; earlier seals of the same document become superseded.
pub fn issue(
    document_type: &str,
    entity: &str,
    record_id: &str,
    family_id: &str,
    meta: Meta,
    issued_by: &str,
    content: &Value,
) -> AppResult<Seal> {
    let content = finite(content);
    let issued_at = now();
    let sealed = json!({
        "document_type": document_type, "number": meta.number, "title": meta.title,
        "project": meta.project, "issuer": meta.issuer, "issued_at": issued_at,
        "issued_by": issued_by, "content": content,
    });
    let hash = digest(&sealed);
    docstore::with_lock(LOCK, || {
        let mut code = hash[..12].to_uppercase();
        let taken = docstore::read_text(&format!("seal-code/{code}"))?.unwrap_or_default();
        if !taken.is_empty() && py::strip(&taken) != hash {
            code = hash[..16].to_uppercase();
        }
        let seal = json!({
            "hash": hash, "code": code, "document_type": document_type, "entity": entity,
            "record_id": record_id, "family": family_id, "number": sealed["number"],
            "title": sealed["title"], "project": sealed["project"], "issuer": sealed["issuer"],
            "issued_at": issued_at, "issued_by": issued_by, "status": "valid",
            "superseded_by": "", "revoked_at": "", "sealed": sealed,
        });
        let Value::Object(seal) = seal else {
            return Err(AppError::internal("seal is not an object"));
        };
        let mut hashes: Vec<Value> = Vec::new();
        for mut earlier in family(entity, family_id)? {
            hashes.push(earlier.get("hash").cloned().unwrap_or(Value::Null));
            if earlier.get("status").and_then(Value::as_str) != Some("superseded") {
                earlier.insert("status".into(), json!("superseded"));
                earlier.insert("superseded_by".into(), json!(hash));
                write(&earlier)?;
            }
        }
        write(&seal)?;
        docstore::write_text(&format!("seal-code/{code}"), &hash, false)?;
        hashes.push(json!(hash));
        docstore::write_text(
            &family_doc(entity, family_id)?,
            &pyjson::dumps(&Value::Array(hashes), Style::DEFAULT),
            false,
        )?;
        Ok(seal)
    })
}

/// Withdraws the valid seal(s) of a document (approval reopened, authorisation withdrawn).
pub fn revoke(entity: &str, family_id: &str) -> AppResult<usize> {
    docstore::with_lock(LOCK, || {
        let mut count = 0;
        for mut seal in family(entity, family_id)? {
            if seal.get("status").and_then(Value::as_str) == Some("valid") {
                seal.insert("status".into(), json!("revoked"));
                seal.insert("revoked_at".into(), json!(now()));
                write(&seal)?;
                count += 1;
            }
        }
        Ok(count)
    })
}

/// Python's `re.sub(r"[\s-]", "", text)`.
fn without_spaces_and_dashes(text: &str) -> String {
    text.chars()
        .filter(|c| *c != '-' && !py::is_space(*c))
        .collect()
}

/// A seal by its full hash or its short code (dashes, spaces and case ignored).
pub fn lookup(token: &str) -> AppResult<Option<Seal>> {
    let raw = py::strip(token);
    let lower = raw.to_lowercase();
    if is_hash(&lower) {
        return read(&lower);
    }
    let code = without_spaces_and_dashes(raw).to_uppercase();
    if !is_code(&code) {
        return Ok(None);
    }
    let hash = docstore::read_text(&format!("seal-code/{code}"))?.unwrap_or_default();
    let hash = py::strip(&hash);
    if hash.is_empty() {
        return Ok(None);
    }
    read(hash)
}

/// The stored content still gives the hash it was issued with.
pub fn intact(seal: &Seal) -> bool {
    let sealed = seal.get("sealed").unwrap_or(&Value::Null);
    seal.get("hash").and_then(Value::as_str) == Some(digest(sealed).as_str())
}

/// `str(value)[:10]` of a field (`""` when missing; `or ""` when `falsy_empty`).
fn date_part(seal: &Seal, key: &str, falsy_empty: bool) -> String {
    let text = match seal.get(key) {
        None => String::new(),
        Some(v) if falsy_empty => py::str_or_empty(Some(v)),
        Some(v) => py::str_of(v),
    };
    py::truncate(&text, 10)
}

/// What the public verify page shows: no technical data.
pub fn public_view(seal: &Seal) -> AppResult<Value> {
    let newer = if seal.get("status").and_then(Value::as_str) == Some("superseded") {
        read(&py::str_or_empty(seal.get("superseded_by")))?
    } else {
        None
    };
    let status = if intact(seal) {
        seal.get("status").cloned().unwrap_or(Value::Null)
    } else {
        json!("invalid")
    };
    Ok(json!({
        "document_type": get_or_empty(seal, "document_type"),
        "number": get_or_empty(seal, "number"),
        "title": get_or_empty(seal, "title"),
        "project": get_or_empty(seal, "project"),
        "issuer": get_or_empty(seal, "issuer"),
        "date": date_part(seal, "issued_at", false),
        "status": status,
        "code": format_code(&str_key(seal, "code")),
        "hash": get_or_empty(seal, "hash"),
        "revoked_on": date_part(seal, "revoked_at", true),
        "superseded_by": newer.map(|n| format_code(&str_key(&n, "code"))).unwrap_or_default(),
    }))
}

/// Seal facts for signed-in staff (record views).
pub fn summary(seal: Option<&Seal>) -> AppResult<Value> {
    let Some(seal) = seal.filter(|s| !s.is_empty()) else {
        return Ok(Value::Null);
    };
    let mut out = public_view(seal)?;
    if let Value::Object(map) = &mut out {
        map.insert("issued_at".into(), get_or_empty(seal, "issued_at"));
        map.insert("issued_by".into(), get_or_empty(seal, "issued_by"));
        map.insert("intact".into(), json!(intact(seal)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hashes printed by `python3 -c 'from backend.app import seals; print(seals.digest(...))'`.
    #[test]
    fn digest_matches_python() {
        let cases: [(&str, &str); 6] = [
            (
                "null",
                "74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b",
            ),
            (
                r#"{"b": 1, "a": [1.0, 2.5, -0.0, 1e+22, 1e-07], "c": {"z": null, "y": true}}"#,
                "e470960ab8a10aa26e2031794ac6b91b2c4d6cc7660f6fcdbb2255f2cf8b2c00",
            ),
            (
                r#"{"text": "Lempung é – \"x\"\n\t\u0001", "é": 1, "e": 2, "Z": 3}"#,
                "d1c52467c119843c42f3dd2fef17d9f2b2c2edea6c8057d0c8670712fa30f39f",
            ),
            (
                r#"{"n": 750000000, "f": 0.1, "g": 100000000000000000.0, "h": 1.5e300}"#,
                "75aafedcdf7a9745dce3a09ff6d30524fda2f3f90c367bbe0ba923f07bd3810e",
            ),
            (
                r#"[{"k": "😀 emoji", "kg/cm²": 12.0}]"#,
                "299c135f6c99c2d8a8734bae717d6806a8c31bfb555ec84fc83b93c5891f4eea",
            ),
            (
                r#"{"": "", "a b": [], "ab": {}}"#,
                "35d13fc56f5ee1d693ab0bfbe67d23194a2b5d5a928d821ac3ea01a3d41470cb",
            ),
        ];
        for (input, expected) in cases {
            let value: Value = serde_json::from_str(input).unwrap();
            assert_eq!(digest(&value), expected, "{input}");
        }
    }

    #[test]
    fn canonical_text_matches_python() {
        let value: Value =
            serde_json::from_str(r#"{"b": 1, "a": [1.0, 2.5], "é": "ü\n", "A": null}"#).unwrap();
        assert_eq!(
            canonical(&value),
            "{\"A\":null,\"a\":[1.0,2.5],\"b\":1,\"é\":\"ü\\n\"}"
        );
    }

    #[test]
    fn codes() {
        assert_eq!(format_code("ABCDEF012345"), "ABCD-EF01-2345");
        assert_eq!(format_code("ABCDEF0123456789"), "ABCD-EF01-2345-6789");
        assert_eq!(format_code("ABCDE"), "ABCD-E");
        assert_eq!(format_code(""), "");
        assert!(is_code("ABCDEF012345") && !is_code("ABCDEF01234") && !is_code("abcdef012345"));
        assert!(is_hash(&"a".repeat(64)) && !is_hash(&"A".repeat(64)) && !is_hash(&"a".repeat(63)));
        assert!(is_safe("lab_tests") && is_safe("a1-b") && !is_safe("") && !is_safe("../x"));
        assert_eq!(without_spaces_and_dashes(" ab-cd\tef\u{a0}12 "), "abcdef12");
    }

    #[test]
    fn intact_and_views() {
        let sealed = json!({"document_type": "Laboratory test result", "number": "BH-01 / UDS-1",
            "title": "Atterberg limits", "project": "Gedung", "issuer": "", "issued_at": "2026-10-20T01:02:03+00:00",
            "issued_by": "a@example.com", "content": {"x": 1.0}});
        let hash = digest(&sealed);
        let seal: Seal = json!({"hash": hash, "code": hash[..12].to_uppercase(), "document_type": "Laboratory test result",
            "number": "BH-01 / UDS-1", "title": "Atterberg limits", "project": "Gedung", "issuer": "",
            "issued_at": "2026-10-20T01:02:03+00:00", "issued_by": "a@example.com", "status": "revoked",
            "superseded_by": "", "revoked_at": "2026-10-21T00:00:00+00:00", "sealed": sealed})
        .as_object()
        .cloned()
        .unwrap();
        assert!(intact(&seal));
        let view = public_view(&seal).unwrap();
        assert_eq!(view["status"], "revoked");
        assert_eq!(view["date"], "2026-10-20");
        assert_eq!(view["revoked_on"], "2026-10-21");
        assert_eq!(view["code"], format_code(&hash[..12].to_uppercase()));
        assert_eq!(view.as_object().unwrap().len(), 11);
        let mut tampered = seal.clone();
        tampered["sealed"]["content"]["x"] = json!(2.0);
        assert_eq!(public_view(&tampered).unwrap()["status"], "invalid");
        // 1 and 1.0 are different JSON texts, so a different hash.
        let mut as_int = seal.clone();
        as_int["sealed"]["content"]["x"] = json!(1);
        assert!(!intact(&as_int));
        let s = summary(Some(&seal)).unwrap();
        assert_eq!(s["intact"], true);
        assert_eq!(s["issued_by"], "a@example.com");
        assert_eq!(summary(None).unwrap(), Value::Null);
    }
}
