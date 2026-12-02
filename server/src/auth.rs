//! Accounts, passwords, sessions, sign-in throttling, two-step verification and password reset
//! (port of `auth.py`). The stored formats are the Python ones, so existing accounts, sessions,
//! recovery codes and lockouts keep working:
//!
//! * `users.json`: a list of `{"email", "password", "role", ...extra}` sorted by lowercase email,
//!   written with `json.dumps(payload, indent=2) + "\n"`;
//! * password hashes `pbkdf2_sha256$600000$<salt hex>$<digest hex>` (legacy `sha256$salt$digest`
//!   and plain text are accepted once and upgraded on the next sign-in);
//! * tokens `base64url(json payload).hex(hmac_sha256(secret, base64 part))`.

use std::sync::OnceLock;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{blocking, AppError, AppResult};
use crate::pyjson::{self, Style};
use crate::{config, docstore, py, secrets};

pub const USERS_DOC: &str = "users.json";
pub const SECRET_DOC: &str = ".token_secret";
pub const THROTTLE_DOC: &str = "login_throttle.json";
/// general = field staff; manager = project leader / commercial; lab = laboratory; finance =
/// invoices; client = read-only account of a customer, limited to the client portal.
pub const VALID_ROLES: [&str; 6] = ["admin", "manager", "general", "lab", "finance", "client"];
/// The only signed-in endpoints a client account may call (default deny).
pub const CLIENT_PATHS: [&str; 5] = [
    "/api/auth/me",
    "/api/auth/change-password",
    "/api/auth/2fa/",
    "/api/auth/recovery-codes",
    "/api/client/",
];
pub const MIN_PASSWORD_LENGTH: usize = 8;
pub const PBKDF2_ITERATIONS: u32 = 600_000;
const HASH_PREFIX: &str = "pbkdf2_sha256";
const LEGACY_PREFIX: &str = "sha256";
const WEAK_SECRETS: [&str; 5] = ["", "change-me-please", "changeme", "secret", "password"];
/// Two-step verification and recovery codes, kept with the account in users.json.
const EXTRA_FIELDS: [&str; 7] = [
    "name",
    "totp_secret",
    "totp_enabled",
    "totp_pending",
    "totp_last",
    "recovery_codes",
    "client_ids",
];

pub const MAX_FAILED_LOGINS: usize = 5;
pub const LOCKOUT_WINDOW_SECONDS: f64 = 15.0 * 60.0;
const MAX_TRACKED_KEYS: usize = 10_000;

pub const TOTP_STEP: i64 = 30;
pub const TOTP_DIGITS: usize = 6;
pub const RECOVERY_CODE_COUNT: usize = 10;
const RECOVERY_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"; // no 0/O, 1/I
pub const RECOVERY_ITERATIONS: u32 = 60_000;

pub const RESET_TTL: i64 = 30 * 60;
pub const RESET_MAILS_PER_HOUR: usize = 3;

/// One account as stored (email, password, role and the extra fields).
pub type User = Map<String, Value>;
/// Accounts by lowercase email, in file order.
pub type Users = IndexMap<String, User>;

fn bad_request(detail: &str) -> AppError {
    AppError::http(400, detail)
}

fn unauthorized(detail: &str) -> AppError {
    AppError::http(401, detail)
}

fn str_field<'a>(user: &'a User, key: &str) -> &'a str {
    user.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The role of a loaded account.
pub fn role_of(user: &User) -> String {
    user.get("role")
        .and_then(Value::as_str)
        .unwrap_or("general")
        .to_string()
}

// --------------------------------------------------------------------------- email

pub const EMAIL_MAX_LENGTH: usize = 254;

/// One rule for every place an email enters the app (`models.normalize_email`): trimmed,
/// at most 254 characters, `^[^@\s]+@[^@\s]+$`. Intranet domains such as `ops@site.local` work.
pub fn normalize_email(value: &str) -> Result<String, String> {
    let text = py::strip(value);
    let valid = !text.is_empty() && py::len(text) <= EMAIL_MAX_LENGTH && {
        let mut parts = text.split('@');
        let ok_part =
            |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && !p.chars().any(py::is_space));
        ok_part(parts.next()) && ok_part(parts.next()) && parts.next().is_none()
    };
    if valid {
        Ok(text.to_string())
    } else {
        Err("Enter a valid email address (name@domain)".into())
    }
}

// --------------------------------------------------------------------------- token secret

static TOKEN_SECRET: OnceLock<String> = OnceLock::new();

/// Resolves the token signing secret once at startup (`_resolve_token_secret`):
/// `AUTH_TOKEN_SECRET` when set (not a known weak value, at least 16 characters), otherwise a
/// random secret generated once and stored with the data.
pub fn init_token_secret() -> Result<(), String> {
    if TOKEN_SECRET.get().is_some() {
        return Ok(());
    }
    let secret = resolve_token_secret()?;
    let _ = TOKEN_SECRET.set(secret);
    Ok(())
}

pub fn resolve_token_secret() -> Result<String, String> {
    if let Some(configured) = config::env("AUTH_TOKEN_SECRET").filter(|v| !py::strip(v).is_empty())
    {
        if WEAK_SECRETS.contains(&py::strip(&configured).to_lowercase().as_str())
            || py::len(&configured) < 16
        {
            return Err("AUTH_TOKEN_SECRET is a known weak value or shorter than 16 characters. \
                        Generate one with: python -c \"import secrets; print(secrets.token_urlsafe(48))\""
                .into());
        }
        return Ok(configured);
    }
    let generated = docstore::with_lock(
        SECRET_DOC,
        || -> Result<Result<String, String>, docstore::StoreError> {
            let stored = docstore::read_text(SECRET_DOC)?.unwrap_or_default();
            let stored = py::strip(&stored);
            if py::len(stored) >= 32 {
                return Ok(Ok(stored.to_string()));
            }
            let generated = secrets::token_urlsafe(48);
            docstore::write_text(SECRET_DOC, &format!("{generated}\n"), true)?;
            Ok(Err(generated))
        },
    )
    .map_err(|e| e.to_string())?;
    match generated {
        Ok(stored) => Ok(stored),
        Err(generated) => {
            tracing::warn!("AUTH_TOKEN_SECRET is not set; generated a random secret and stored it with the data.");
            Ok(generated)
        }
    }
}

fn token_secret() -> &'static str {
    TOKEN_SECRET.get().map(String::as_str).unwrap_or("")
}

/// `AUTH_TOKEN_TTL` (default 8 hours).
pub fn token_ttl() -> i64 {
    std::env::var("AUTH_TOKEN_TTL")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(28_800)
}

// --------------------------------------------------------------------------- hashing

/// PBKDF2-HMAC-SHA256 (`hashlib.pbkdf2_hmac("sha256", ...)`), 32 bytes as hex. `ring` is already
/// in the tree (rustls) and is compiled optimised in every build, so a sign-in also stays fast in
/// debug builds and the test suite (the generic `pbkdf2` crate was instantiated unoptimised here).
fn pbkdf2_hex(password: &[u8], salt: &[u8], iterations: u32) -> String {
    let mut out = [0u8; 32];
    let rounds = std::num::NonZeroU32::new(iterations).unwrap_or(std::num::NonZeroU32::MIN);
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        rounds,
        salt,
        password,
        &mut out,
    );
    secrets::hex(&out)
}

/// Constant-time comparison of two byte strings (`hmac.compare_digest`).
pub fn compare_digest(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

pub fn hash_password(password: &str) -> String {
    let salt = secrets::token_hex(16);
    let digest = pbkdf2_hex(
        password.as_bytes(),
        &secrets::from_hex(&salt).unwrap_or_default(),
        PBKDF2_ITERATIONS,
    );
    format!("{HASH_PREFIX}${PBKDF2_ITERATIONS}${salt}${digest}")
}

fn needs_rehash(stored: &str) -> bool {
    if !stored.starts_with(&format!("{HASH_PREFIX}$")) {
        return true;
    }
    match stored.split('$').nth(1).and_then(py_int_text) {
        Some(iterations) => iterations < i64::from(PBKDF2_ITERATIONS),
        None => true,
    }
}

/// `int(text)` for a decimal string (surrounding whitespace, a sign and `_` separators allowed).
fn py_int_text(text: &str) -> Option<i64> {
    let t = py::strip(text);
    let cleaned: String = t.chars().filter(|c| *c != '_').collect();
    if cleaned.is_empty() || t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    cleaned.parse().ok()
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    if stored.starts_with(&format!("{HASH_PREFIX}$")) {
        let parts: Vec<&str> = stored.splitn(4, '$').collect();
        if parts.len() != 4 {
            return false;
        }
        let (Some(iterations), Some(salt)) = (py_int_text(parts[1]), secrets::from_hex(parts[2]))
        else {
            return false;
        };
        // Python rejects iteration counts below 1; huge counts are refused here too (a hand-edited
        // file must not make a sign-in run for hours).
        if !(1..=10_000_000).contains(&iterations) {
            return false;
        }
        let calc = pbkdf2_hex(password.as_bytes(), &salt, iterations as u32);
        return compare_digest(calc.as_bytes(), parts[3].as_bytes());
    }
    if stored.starts_with(&format!("{LEGACY_PREFIX}$")) {
        let parts: Vec<&str> = stored.splitn(3, '$').collect();
        if parts.len() != 3 {
            return false;
        }
        let calc = secrets::hex(&Sha256::digest(
            format!("{}{}", parts[1], password).as_bytes(),
        ));
        return compare_digest(calc.as_bytes(), parts[2].as_bytes());
    }
    // Plain-text value from a hand-edited users.json: accepted once, then upgraded.
    compare_digest(stored.as_bytes(), password.as_bytes())
}

fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| hash_password(&secrets::token_urlsafe(12)))
}

// --------------------------------------------------------------------------- user store

fn normalize_role(entry: &Map<String, Value>, email: &str) -> String {
    let raw = match entry.get("role") {
        Some(v) if py::truthy(v) => Some(v),
        _ => entry.get("type"),
    };
    let role = match raw {
        Some(Value::Null) | None => String::new(),
        Some(v) => py::strip(&py::str_of(v)).to_lowercase(),
    };
    if VALID_ROLES.contains(&role.as_str()) {
        return role;
    }
    tracing::warn!(
        "users.json: account {email} has {} role {:?}; treating it as 'general'. Set \"role\": \"admin\" explicitly for administrators.",
        if role.is_empty() { "no" } else { "an unknown" },
        raw.map(py::repr_of).unwrap_or_else(|| "None".into())
    );
    "general".into()
}

/// All accounts (`_load_users`). Both the oldest format (`{"email": "password"}`, every account
/// an administrator) and the list format are read.
pub fn load_users() -> AppResult<Users> {
    let mut users = Users::new();
    let Some(text) = docstore::read_text(USERS_DOC)? else {
        return Ok(users);
    };
    if py::strip(&text).is_empty() {
        return Ok(users);
    }
    let payload: Value = serde_json::from_str(&text)
        .map_err(|e| AppError::Internal(format!("Invalid users.json: {e}")))?;
    match payload {
        Value::Object(map) => {
            for (email, password) in map {
                let email = py::strip(&email).to_string();
                let Some(password) = password.as_str().filter(|p| !p.is_empty()) else {
                    continue;
                };
                if email.is_empty() {
                    continue;
                }
                let mut user = User::new();
                user.insert("email".into(), json!(email));
                user.insert("password".into(), json!(password));
                user.insert("role".into(), json!("admin"));
                users.insert(email.to_lowercase(), user);
            }
        }
        Value::Array(entries) => {
            for entry in entries {
                let Value::Object(entry) = entry else {
                    continue;
                };
                let Some(email) = entry
                    .get("email")
                    .and_then(Value::as_str)
                    .filter(|e| !py::strip(e).is_empty())
                else {
                    continue;
                };
                let password = match entry.get("password_hash") {
                    Some(v) if py::truthy(v) => Some(v),
                    _ => entry.get("password"),
                };
                let Some(password) = password.and_then(Value::as_str).filter(|p| !p.is_empty())
                else {
                    continue;
                };
                let email = py::strip(email).to_string();
                let mut user = User::new();
                user.insert("email".into(), json!(email));
                user.insert("password".into(), json!(password));
                user.insert("role".into(), json!(normalize_role(&entry, &email)));
                for field in EXTRA_FIELDS {
                    if let Some(value) = entry.get(field) {
                        user.insert(field.into(), value.clone());
                    }
                }
                users.insert(email.to_lowercase(), user);
            }
        }
        _ => {}
    }
    Ok(users)
}

/// Writes users.json (`_save_users`).
pub fn save_users(users: &Users) -> AppResult<()> {
    let mut keys: Vec<&String> = users.keys().collect();
    keys.sort();
    let mut payload = Vec::with_capacity(keys.len());
    for key in keys {
        let user = &users[key];
        let mut entry = Map::new();
        entry.insert(
            "email".into(),
            user.get("email").cloned().unwrap_or(Value::Null),
        );
        entry.insert(
            "password".into(),
            user.get("password").cloned().unwrap_or(Value::Null),
        );
        entry.insert(
            "role".into(),
            user.get("role")
                .cloned()
                .unwrap_or_else(|| json!("general")),
        );
        for field in EXTRA_FIELDS {
            if let Some(value) = user.get(field) {
                if !py::is_blank_or_false(value) {
                    entry.insert(field.into(), value.clone());
                }
            }
        }
        payload.push(Value::Object(entry));
    }
    let text = pyjson::dumps(&Value::Array(payload), Style::INDENT2) + "\n";
    docstore::write_text(USERS_DOC, &text, true)?;
    Ok(())
}

// --------------------------------------------------------------------------- throttling

/// Failure times per key (email, `reset:<email>`, `signup:<address>`).
pub type Throttle = IndexMap<String, Vec<f64>>;

pub fn load_throttle() -> AppResult<Throttle> {
    let mut out = Throttle::new();
    let Some(text) = docstore::read_text(THROTTLE_DOC)? else {
        return Ok(out);
    };
    if text.is_empty() {
        return Ok(out);
    }
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else {
        return Ok(out);
    };
    for (key, times) in data {
        if let Value::Array(times) = times {
            let times = times
                .iter()
                .filter_map(|t| match t {
                    Value::Number(n) => n.as_f64(),
                    Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                    _ => None,
                })
                .collect();
            out.insert(key, times);
        }
    }
    Ok(out)
}

fn save_throttle(data: &Throttle) -> AppResult<()> {
    let value = Value::Object(
        data.iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    Value::Array(v.iter().map(|t| crate::calcbase::float(*t)).collect()),
                )
            })
            .collect(),
    );
    docstore::write_text(
        THROTTLE_DOC,
        &pyjson::dumps(&value, Style::COMPACT_ASCII),
        true,
    )?;
    Ok(())
}

fn live(data: Throttle, now: f64) -> Throttle {
    live_bounded(data, now, MAX_TRACKED_KEYS)
}

/// `_live` with the key limit as a parameter (`_MAX_TRACKED_KEYS`, patched by a test).
fn live_bounded(data: Throttle, now: f64, max_keys: usize) -> Throttle {
    let cutoff = |key: &str| {
        now - if key.starts_with("reset:") || key.starts_with("signup:") {
            3600.0
        } else {
            LOCKOUT_WINDOW_SECONDS
        }
    };
    let mut live: Throttle = data
        .into_iter()
        .map(|(k, v)| {
            let c = cutoff(&k);
            (k, v.into_iter().filter(|t| *t > c).collect::<Vec<f64>>())
        })
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let overflow = live.len() as i64 - max_keys as i64;
    if overflow > 0 {
        let mut keys: Vec<(String, f64)> = live
            .iter()
            .map(|(k, v)| (k.clone(), v.last().copied().unwrap_or(0.0)))
            .collect();
        keys.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (key, _) in keys.into_iter().take(overflow as usize + max_keys / 2) {
            live.shift_remove(&key);
        }
    }
    live
}

fn check_throttle(key: &str) -> AppResult<()> {
    let now = py::time_now();
    let data = live(load_throttle()?, now);
    let attempts = data.get(key).cloned().unwrap_or_default();
    if attempts.len() >= MAX_FAILED_LOGINS {
        let retry_after = (attempts[0] + LOCKOUT_WINDOW_SECONDS - now).trunc() as i64 + 1;
        return Err(
            AppError::http(429, "Too many failed sign-in attempts. Try again later.")
                .with_header("Retry-After", retry_after.max(1).to_string()),
        );
    }
    Ok(())
}

fn record_failure(key: &str) -> AppResult<()> {
    let now = py::time_now();
    docstore::with_lock(THROTTLE_DOC, || {
        let mut data = live(load_throttle()?, now);
        data.entry(key.to_string()).or_default().push(now);
        save_throttle(&live(data, now))
    })
}

fn clear_failures(key: &str) -> AppResult<()> {
    docstore::with_lock(THROTTLE_DOC, || {
        let mut data = load_throttle()?;
        if data.shift_remove(key).is_some() {
            save_throttle(&data)?;
        }
        Ok(())
    })
}

pub fn reset_login_throttle() -> AppResult<()> {
    docstore::delete(THROTTLE_DOC)?;
    Ok(())
}

/// Lock name for one account's sign-in attempts (64 buckets).
fn login_lock(email_key: &str) -> String {
    let digest = Sha256::digest(email_key.as_bytes());
    format!("login:{}", digest[31] % 64)
}

fn invalid_credentials() -> AppError {
    unauthorized("Invalid credentials")
}

/// Checks a sign-in (password, and the authenticator or a recovery code when two-step
/// verification is on). Unknown emails cost the same as wrong passwords.
pub fn authenticate_user(
    email: &str,
    password: &str,
    otp: Option<&str>,
    check_otp: bool,
) -> AppResult<User> {
    let email_key = py::strip(email).to_lowercase();
    let otp = otp.unwrap_or("");
    let mut failure: Option<AppError> = None;
    let user = docstore::with_lock(&login_lock(&email_key), || -> AppResult<Option<User>> {
        check_throttle(&email_key)?;
        let found = load_users()?.get(&email_key).cloned();
        let stored = found.as_ref().map(|u| str_field(u, "password").to_string());
        let valid = verify_password(password, stored.as_deref().unwrap_or(dummy_hash()));
        let (Some(mut user), true) = (found, valid) else {
            record_failure(&email_key)?;
            failure = Some(invalid_credentials());
            return Ok(None);
        };
        let needs_otp = check_otp && py::truthy_opt(user.get("totp_enabled"));
        if needs_otp && py::strip(otp).is_empty() {
            return Err(unauthorized("otp_required"));
        }
        let old_password = str_field(&user, "password").to_string();
        let rehash = needs_rehash(&old_password).then(|| hash_password(password));
        if needs_otp || rehash.is_some() {
            docstore::with_lock(USERS_DOC, || -> AppResult<()> {
                let mut users = load_users()?;
                let Some(current) = users
                    .get_mut(&email_key)
                    .filter(|c| str_field(c, "password") == old_password)
                else {
                    failure = Some(invalid_credentials());
                    return Ok(());
                };
                if needs_otp && !accept_second_factor(current, otp) {
                    failure = Some(unauthorized("Invalid authentication code"));
                    return Ok(());
                }
                if let Some(hash) = &rehash {
                    current.insert("password".into(), json!(hash));
                }
                let snapshot = current.clone();
                save_users(&users)?;
                user = snapshot;
                Ok(())
            })?;
            if failure.is_some() {
                record_failure(&email_key)?;
            }
        }
        Ok(Some(user))
    })?;
    if let Some(failure) = failure {
        return Err(failure);
    }
    let user = user.ok_or_else(invalid_credentials)?;
    clear_failures(&email_key)?;
    Ok(user)
}

// --------------------------------------------------------------------------- tokens

pub fn sign(payload: &str) -> String {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(token_secret().as_bytes()) else {
        return String::new();
    };
    mac.update(payload.as_bytes());
    secrets::hex(&mac.finalize().into_bytes())
}

pub fn encode_payload(data: &Value) -> String {
    let raw = pyjson::dumps(data, Style::COMPACT_ASCII);
    base64::engine::general_purpose::URL_SAFE.encode(raw.as_bytes())
}

fn decode_payload(token: &str) -> AppResult<Map<String, Value>> {
    let invalid = || unauthorized("Invalid token payload");
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let normalised: String = token
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    let raw = engine
        .decode(normalised.as_bytes())
        .map_err(|_| invalid())?;
    let text = String::from_utf8(raw).map_err(|_| invalid())?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(invalid()),
    }
}

/// Changes whenever the account is recreated or its password changes, so older tokens stop working.
fn credential_fingerprint(user: &User) -> String {
    sign(&format!("fp:{}", str_field(user, "password")))[..16].to_string()
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn generate_token(email: &str) -> AppResult<String> {
    let users = load_users()?;
    let user = users
        .get(&py::strip(email).to_lowercase())
        .ok_or_else(|| unauthorized("User no longer exists"))?;
    let payload = json!({"email": user["email"], "exp": now_secs() + token_ttl(), "fp": credential_fingerprint(user)});
    let encoded = encode_payload(&payload);
    let signature = sign(&encoded);
    Ok(format!("{encoded}.{signature}"))
}

fn exp_of(payload: &Map<String, Value>) -> Option<f64> {
    match payload.get("exp") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn validate_token(token: &str) -> AppResult<Map<String, Value>> {
    let Some((encoded, signature)) = token.rsplit_once('.') else {
        return Err(unauthorized("Invalid token format"));
    };
    if !compare_digest(signature.as_bytes(), sign(encoded).as_bytes()) {
        return Err(unauthorized("Invalid token signature"));
    }
    let payload = decode_payload(encoded)?;
    if py::truthy_opt(payload.get("purpose")) {
        // Password-reset links are signed the same way but are never sessions.
        return Err(unauthorized("Invalid token"));
    }
    match exp_of(&payload) {
        Some(exp) if exp >= now_secs() as f64 => Ok(payload),
        _ => Err(unauthorized("Token expired")),
    }
}

/// The signed-in user of a request (`get_current_user`).
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub email: String,
    pub role: String,
    pub totp_enabled: bool,
    pub client_ids: Vec<Value>,
}

impl CurrentUser {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
}

/// `list(x or [])` for the client ids of an account.
fn list_of(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(s)) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Some(Value::Object(map)) => map.keys().map(|k| Value::String(k.clone())).collect(),
        _ => Vec::new(),
    }
}

/// Checks the `Authorization` header of a request to `path`.
pub fn current_user(authorization: Option<&str>, path: &str) -> AppResult<CurrentUser> {
    let missing = || unauthorized("Authorization header missing");
    let header = authorization
        .filter(|h| !h.is_empty())
        .ok_or_else(missing)?;
    let (scheme, token) = header.split_once(' ').unwrap_or((header, ""));
    if scheme.is_empty() || token.is_empty() || scheme.to_lowercase() != "bearer" {
        return Err(missing());
    }
    let payload = validate_token(token)?;
    let email = payload
        .get("email")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty());
    let email = email.ok_or_else(|| unauthorized("Token missing email"))?;
    let users = load_users()?;
    let user = users
        .get(&email.to_lowercase())
        .ok_or_else(|| unauthorized("User no longer exists"))?;
    let fingerprint = payload.get("fp").and_then(Value::as_str);
    if !fingerprint
        .is_some_and(|fp| compare_digest(fp.as_bytes(), credential_fingerprint(user).as_bytes()))
    {
        return Err(unauthorized("Session is no longer valid; sign in again"));
    }
    let role = role_of(user);
    if role == "client"
        && !CLIENT_PATHS
            .iter()
            .any(|p| path == *p || (p.ends_with('/') && path.starts_with(p)))
    {
        return Err(AppError::http(
            403,
            "Client accounts can only open the client portal",
        ));
    }
    Ok(CurrentUser {
        email: str_field(user, "email").to_string(),
        client_ids: if role == "client" {
            list_of(user.get("client_ids"))
        } else {
            Vec::new()
        },
        totp_enabled: py::truthy_opt(user.get("totp_enabled")),
        role,
    })
}

/// The `Authorization` header as text (bytes outside ASCII read as Latin-1, like Starlette).
fn header_text(parts: &Parts) -> Option<String> {
    parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .map(|v| v.as_bytes().iter().map(|b| *b as char).collect())
}

impl<S: Send + Sync> FromRequestParts<S> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let header = header_text(parts);
        let path = parts.uri.path().to_string();
        blocking(move || current_user(header.as_deref(), &path)).await
    }
}

/// A signed-in administrator (`require_admin`): 401 without a session, 403 for other roles.
#[derive(Debug, Clone)]
pub struct AdminUser(pub CurrentUser);

impl<S: Send + Sync> FromRequestParts<S> for AdminUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let user = CurrentUser::from_request_parts(parts, state).await?;
        if !user.is_admin() {
            return Err(AppError::http(
                403,
                "Admin privileges are required for this action",
            ));
        }
        Ok(AdminUser(user))
    }
}

/// `get_current_user` for handlers that check the session themselves (after matching a route).
pub async fn user_from_headers(
    headers: &axum::http::HeaderMap,
    path: &str,
) -> AppResult<CurrentUser> {
    let header = headers
        .get(axum::http::header::AUTHORIZATION)
        .map(|v| v.as_bytes().iter().map(|b| *b as char).collect::<String>());
    let path = path.to_string();
    blocking(move || current_user(header.as_deref(), &path)).await
}

/// `require_admin` for handlers that check the session themselves.
pub async fn admin_from_headers(
    headers: &axum::http::HeaderMap,
    path: &str,
) -> AppResult<CurrentUser> {
    let user = user_from_headers(headers, path).await?;
    if !user.is_admin() {
        return Err(AppError::http(
            403,
            "Admin privileges are required for this action",
        ));
    }
    Ok(user)
}

// --------------------------------------------------------------------------- user management

/// Accounts for the admin page.
pub fn list_users() -> AppResult<Vec<Value>> {
    Ok(load_users()?
        .values()
        .map(|u| {
            json!({
                "email": u.get("email").cloned().unwrap_or(Value::Null),
                "name": if py::truthy_opt(u.get("name")) { u["name"].clone() } else { json!("") },
                "role": role_of(u),
                "totp_enabled": py::truthy_opt(u.get("totp_enabled")),
                "client_ids": list_of(u.get("client_ids")),
            })
        })
        .collect())
}

/// The client records a client account belongs to.
pub fn set_client_links(email: &str, client_ids: &[String]) -> AppResult<Value> {
    let email_key = py::strip(email).to_lowercase();
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = users
            .get_mut(&email_key)
            .ok_or_else(|| AppError::http(404, "User not found"))?;
        if role_of(user) != "client" {
            return Err(bad_request("Only client accounts are linked to clients"));
        }
        let mut ids: Vec<String> = client_ids.to_vec();
        ids.sort();
        ids.dedup();
        user.insert("client_ids".into(), json!(ids));
        let out = json!({"email": user["email"], "client_ids": ids});
        save_users(&users)?;
        Ok(out)
    })
}

fn roles_text() -> String {
    let mut roles = VALID_ROLES.to_vec();
    roles.sort();
    format!("Role must be one of: {}", roles.join(", "))
}

pub fn create_user(email: &str, password: &str, role: &str) -> AppResult<(String, String)> {
    if py::strip(email).is_empty() || password.is_empty() {
        return Err(bad_request("Email and password are required"));
    }
    let email = normalize_email(email).map_err(|e| bad_request(&e))?;
    let email_key = email.to_lowercase();
    if py::len(password) < MIN_PASSWORD_LENGTH {
        return Err(bad_request(&format!(
            "Password must be at least {MIN_PASSWORD_LENGTH} characters"
        )));
    }
    if !VALID_ROLES.contains(&role) {
        return Err(bad_request(&roles_text()));
    }
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        if users.contains_key(&email_key) {
            return Err(bad_request("User already exists"));
        }
        let mut user = User::new();
        user.insert("email".into(), json!(email));
        user.insert("password".into(), json!(hash_password(password)));
        user.insert("role".into(), json!(role));
        users.insert(email_key.clone(), user);
        save_users(&users)
    })?;
    Ok((email, role.to_string()))
}

fn check_new_password(password: &str) -> AppResult<()> {
    if password.is_empty() || py::len(password) < MIN_PASSWORD_LENGTH {
        return Err(bad_request(&format!(
            "Password must be at least {MIN_PASSWORD_LENGTH} characters"
        )));
    }
    Ok(())
}

/// Hash for a password that still waits for an account (a sign-up request).
pub fn hash_new_password(password: &str) -> AppResult<String> {
    check_new_password(password)?;
    Ok(hash_password(password))
}

/// Account from an approved sign-up request: the applicant's own password, already hashed.
pub fn create_user_with_hash(
    email: &str,
    password_hash: &str,
    role: &str,
    name: &str,
) -> AppResult<Value> {
    if !VALID_ROLES.contains(&role) {
        return Err(bad_request(&roles_text()));
    }
    if !password_hash.starts_with(&format!("{HASH_PREFIX}$")) {
        return Err(bad_request("The request has no usable password"));
    }
    let email = normalize_email(email).map_err(AppError::Internal)?;
    let name = py::strip(name).to_string();
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        if users.contains_key(&email.to_lowercase()) {
            return Err(AppError::http(409, "User already exists"));
        }
        let mut user = User::new();
        user.insert("email".into(), json!(email));
        user.insert("password".into(), json!(password_hash));
        user.insert("role".into(), json!(role));
        user.insert("name".into(), json!(name));
        users.insert(email.to_lowercase(), user);
        save_users(&users)
    })?;
    Ok(json!({"email": email, "role": role, "name": name}))
}

pub fn user_exists(email: &str) -> AppResult<bool> {
    Ok(load_users()?.contains_key(&py::strip(email).to_lowercase()))
}

pub fn admin_emails() -> AppResult<Vec<String>> {
    Ok(load_users()?
        .values()
        .filter(|u| role_of(u) == "admin")
        .map(|u| str_field(u, "email").to_string())
        .collect())
}

/// At most `per_hour` sign-up requests per source (client address) per hour, across instances.
pub fn allow_signup(source: &str, per_hour: usize) -> AppResult<bool> {
    let key = format!(
        "signup:{}",
        if source.is_empty() { "unknown" } else { source }
    );
    allow_hourly(&key, per_hour)
}

fn allow_hourly(key: &str, per_hour: usize) -> AppResult<bool> {
    let now = py::time_now();
    docstore::with_lock(THROTTLE_DOC, || {
        let mut data = load_throttle()?;
        let mut recent: Vec<f64> = data
            .get(key)
            .map(|v| v.iter().copied().filter(|t| *t > now - 3600.0).collect())
            .unwrap_or_default();
        if recent.len() >= per_hour {
            return Ok(false);
        }
        recent.push(now);
        data.insert(key.to_string(), recent);
        save_throttle(&live(data, now))?;
        Ok(true)
    })
}

/// Replaces a user's password. Existing sessions of that user stop working.
pub fn set_password(email: &str, new_password: &str) -> AppResult<()> {
    check_new_password(new_password)?;
    let email_key = py::strip(email).to_lowercase();
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = users
            .get_mut(&email_key)
            .ok_or_else(|| AppError::http(404, "User not found"))?;
        user.insert("password".into(), json!(hash_password(new_password)));
        save_users(&users)
    })?;
    // A reset usually follows a lockout; the new password must work right away.
    clear_failures(&email_key)
}

/// Self-service change; the current password is checked like a sign-in (same lockout).
pub fn change_own_password(
    email: &str,
    current_password: &str,
    new_password: &str,
) -> AppResult<()> {
    check_new_password(new_password)?;
    if current_password == new_password {
        return Err(bad_request("Choose a password you have not used just now"));
    }
    match authenticate_user(email, current_password, None, false) {
        Ok(_) => {}
        Err(err) if err.status() == 401 => {
            return Err(bad_request("Current password is incorrect"))
        }
        Err(err) => return Err(err),
    }
    set_password(email, new_password)
}

pub fn delete_user(email: &str, acting_email: Option<&str>) -> AppResult<()> {
    let email_key = py::strip(email).to_lowercase();
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let target = users
            .get(&email_key)
            .ok_or_else(|| AppError::http(404, "User not found"))?;
        if acting_email.is_some_and(|a| !a.is_empty() && py::strip(a).to_lowercase() == email_key) {
            return Err(bad_request("You cannot remove your own account"));
        }
        if role_of(target) == "admin"
            && users.values().filter(|u| role_of(u) == "admin").count() <= 1
        {
            return Err(bad_request("Cannot remove the last admin account"));
        }
        users.shift_remove(&email_key);
        save_users(&users)
    })
}

/// True while no account exists yet (a fresh deployment).
pub fn setup_needed() -> AppResult<bool> {
    Ok(load_users()?.is_empty())
}

pub fn first_run_setup_enabled() -> bool {
    let value = config::env("ALLOW_FIRST_RUN_SETUP").unwrap_or_default();
    let value = if value.is_empty() {
        "true".to_string()
    } else {
        value
    };
    !["0", "false", "no", "off"].contains(&py::strip(&value).to_lowercase().as_str())
}

/// First-run setup from the web UI: the first account becomes an admin.
pub fn create_first_admin(email: &str, password: &str) -> AppResult<(String, String)> {
    if !first_run_setup_enabled() {
        return Err(AppError::http(403, "First-run setup is disabled"));
    }
    let allowed = config::env_str("ADMIN_EMAIL").to_lowercase();
    let created = docstore::with_lock(USERS_DOC, || {
        if !load_users()?.is_empty() {
            return Err(AppError::http(409, "Setup is already done; please sign in"));
        }
        if !allowed.is_empty() && py::strip(email).to_lowercase() != allowed {
            return Err(AppError::http(
                403,
                "Use the admin email configured on the server (ADMIN_EMAIL)",
            ));
        }
        create_user(email, password, "admin")
    })?;
    tracing::info!(
        "Created initial admin account for {} via first-run setup",
        created.0
    );
    Ok(created)
}

/// Creates the first admin from ADMIN_EMAIL / ADMIN_PASSWORD if no users exist.
pub fn bootstrap_admin_from_env() -> AppResult<Option<String>> {
    let email = config::env_str("ADMIN_EMAIL");
    let password = config::env("ADMIN_PASSWORD").unwrap_or_default();
    if email.is_empty() || password.is_empty() {
        return Ok(None);
    }
    let created = docstore::with_lock(USERS_DOC, || -> AppResult<bool> {
        if !load_users()?.is_empty() {
            return Ok(false);
        }
        match create_user(&email, &password, "admin") {
            Ok(_) => Ok(true),
            Err(err @ AppError::Http { .. }) => {
                // Do not crash-loop the container: log clearly and keep serving.
                tracing::error!("ADMIN_EMAIL/ADMIN_PASSWORD not used: {}", err.detail_text());
                Ok(false)
            }
            Err(err) => Err(err),
        }
    })?;
    if !created {
        return Ok(None);
    }
    tracing::info!("Created initial admin account for {email}");
    Ok(Some(email))
}

// --------------------------------------------------------------------------- TOTP

pub fn totp_at(secret_b32: &str, counter: i64) -> Option<String> {
    let mut padded = secret_b32.to_uppercase();
    while !padded.len().is_multiple_of(8) {
        padded.push('=');
    }
    let key = data_encoding::BASE32.decode(padded.as_bytes()).ok()?;
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&key).ok()?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let value = u32::from_be_bytes([
        digest[offset],
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]) & 0x7fff_ffff;
    Some(format!(
        "{:0width$}",
        value % 10u32.pow(TOTP_DIGITS as u32),
        width = TOTP_DIGITS
    ))
}

/// Step number of a valid code (±1 step of clock drift), or `None`. Used steps are refused.
pub fn totp_match(secret_b32: &str, code: &str, last_step: i64, now: Option<f64>) -> Option<i64> {
    let code: String = code.chars().filter(|c| c.is_numeric()).collect();
    if code.chars().count() != TOTP_DIGITS {
        return None;
    }
    let step = (now.unwrap_or_else(py::time_now) / TOTP_STEP as f64).floor() as i64;
    [step - 1, step, step + 1].into_iter().find(|candidate| {
        *candidate > last_step
            && totp_at(secret_b32, *candidate)
                .is_some_and(|c| compare_digest(c.as_bytes(), code.as_bytes()))
    })
}

fn clean_code(code: &str) -> String {
    code.to_uppercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn hash_recovery(code: &str) -> String {
    let salt = secrets::token_hex(8);
    let digest = pbkdf2_hex(
        clean_code(code).as_bytes(),
        &secrets::from_hex(&salt).unwrap_or_default(),
        RECOVERY_ITERATIONS,
    );
    format!("pbkdf2${salt}${digest}")
}

fn recovery_matches(code: &str, stored: &str) -> bool {
    let cleaned = clean_code(code);
    if stored.starts_with("pbkdf2$") {
        let parts: Vec<&str> = stored.splitn(3, '$').collect();
        let (Some(salt), Some(digest)) = (
            parts.get(1).and_then(|s| secrets::from_hex(s)),
            parts.get(2),
        ) else {
            return false;
        };
        let calc = pbkdf2_hex(cleaned.as_bytes(), &salt, RECOVERY_ITERATIONS);
        return compare_digest(calc.as_bytes(), digest.as_bytes());
    }
    // First version (unsalted SHA-256).
    let calc = secrets::hex(&Sha256::digest(
        format!("soilboring-recovery:{cleaned}").as_bytes(),
    ));
    compare_digest(calc.as_bytes(), stored.as_bytes())
}

fn new_recovery_codes() -> Vec<String> {
    (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let raw = secrets::choose(RECOVERY_ALPHABET, 12); // 60 bits
            format!("{}-{}-{}", &raw[..4], &raw[4..8], &raw[8..])
        })
        .collect()
}

fn use_recovery_code(user: &mut User, code: &str) -> bool {
    if clean_code(code).chars().count() < 8 {
        return false;
    }
    let mut stored = list_of(user.get("recovery_codes"));
    let found = stored
        .iter()
        .position(|v| recovery_matches(code, &py::str_of(v)));
    match found {
        Some(index) => {
            stored.remove(index);
            user.insert("recovery_codes".into(), Value::Array(stored));
            true
        }
        None => false,
    }
}

/// `int(x or -1)` for `totp_last`.
fn last_step(user: &User) -> i64 {
    match user.get("totp_last") {
        Some(v) if py::truthy(v) => match v {
            Value::Number(n) => n
                .as_i64()
                .or_else(|| n.as_f64().map(|f| f.trunc() as i64))
                .unwrap_or(-1),
            Value::Bool(true) => 1,
            Value::String(s) => py_int_text(s).unwrap_or(-1),
            _ => -1,
        },
        _ => -1,
    }
}

/// A current authenticator code, or one unused recovery code (then used up).
fn accept_second_factor(user: &mut User, code: &str) -> bool {
    let secret = user
        .get("totp_secret")
        .filter(|v| py::truthy(v))
        .map(py::str_of);
    if let Some(secret) = secret {
        if let Some(step) = totp_match(&secret, code, last_step(user), None) {
            user.insert("totp_last".into(), json!(step));
            return true;
        }
    }
    use_recovery_code(user, code)
}

fn user_or_404<'a>(users: &'a mut Users, email: &str) -> AppResult<&'a mut User> {
    users
        .get_mut(&py::strip(email).to_lowercase())
        .ok_or_else(|| AppError::http(404, "User not found"))
}

/// `urllib.parse.quote(text)` (safe characters: letters, digits, `_.-~` and `/`).
pub fn url_quote(text: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'_')
        .remove(b'.')
        .remove(b'-')
        .remove(b'~')
        .remove(b'/');
    percent_encoding::utf8_percent_encode(text, SET).to_string()
}

/// New secret waiting for its first code; the account keeps working as before until then.
pub fn start_totp_setup(email: &str, issuer: &str) -> AppResult<Value> {
    let secret = data_encoding::BASE32
        .encode(&secrets::random_bytes(20))
        .trim_end_matches('=')
        .to_string();
    let user_email = docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = user_or_404(&mut users, email)?;
        if py::truthy_opt(user.get("totp_enabled")) {
            return Err(AppError::http(409, "Two-step verification is already on"));
        }
        user.insert("totp_pending".into(), json!(secret));
        let user_email = str_field(user, "email").to_string();
        save_users(&users)?;
        Ok(user_email)
    })?;
    let label = url_quote(&format!("{issuer}:{user_email}"));
    let uri = format!(
        "otpauth://totp/{label}?secret={secret}&issuer={}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_STEP}",
        url_quote(issuer)
    );
    Ok(json!({"secret": secret, "otpauth_uri": uri}))
}

/// Turns two-step verification on; returns fresh recovery codes (shown once).
pub fn confirm_totp_setup(email: &str, code: &str) -> AppResult<Vec<String>> {
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = user_or_404(&mut users, email)?;
        let pending = user
            .get("totp_pending")
            .filter(|v| py::truthy(v))
            .map(py::str_of);
        let Some(pending) = pending else {
            return Err(bad_request("Start the setup first"));
        };
        let Some(step) = totp_match(&pending, code, -1, None) else {
            return Err(bad_request(
                "The code is not correct; check the time on your phone",
            ));
        };
        let codes = new_recovery_codes();
        user.insert("totp_secret".into(), json!(pending));
        user.insert("totp_enabled".into(), json!(true));
        user.insert("totp_last".into(), json!(step));
        user.insert(
            "recovery_codes".into(),
            json!(codes.iter().map(|c| hash_recovery(c)).collect::<Vec<_>>()),
        );
        user.shift_remove("totp_pending");
        save_users(&users)?;
        Ok(codes)
    })
}

pub fn disable_totp(email: &str) -> AppResult<()> {
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = user_or_404(&mut users, email)?;
        // Recovery codes go too: a lost code sheet must not outlive the phone it backed up.
        for field in [
            "totp_secret",
            "totp_enabled",
            "totp_pending",
            "totp_last",
            "recovery_codes",
        ] {
            user.shift_remove(field);
        }
        save_users(&users)
    })
}

pub fn regenerate_recovery_codes(email: &str) -> AppResult<Vec<String>> {
    let codes = new_recovery_codes();
    let hashed: Vec<String> = codes.iter().map(|c| hash_recovery(c)).collect();
    docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = user_or_404(&mut users, email)?;
        user.insert("recovery_codes".into(), json!(hashed));
        save_users(&users)
    })?;
    Ok(codes)
}

pub fn recovery_codes_left(email: &str) -> AppResult<usize> {
    let users = load_users()?;
    Ok(users
        .get(&py::strip(email).to_lowercase())
        .map(|u| list_of(u.get("recovery_codes")).len())
        .unwrap_or(0))
}

/// Forgotten password: a recovery code proves the account owner (plus the current authenticator
/// code when two-step verification is on).
pub fn reset_with_recovery_code(
    email: &str,
    code: &str,
    new_password: &str,
    otp: Option<&str>,
) -> AppResult<()> {
    check_new_password(new_password)?;
    let email_key = py::strip(email).to_lowercase();
    let ok = docstore::with_lock(&login_lock(&email_key), || -> AppResult<bool> {
        check_throttle(&email_key)?;
        let ok = docstore::with_lock(USERS_DOC, || -> AppResult<bool> {
            let mut users = load_users()?;
            let Some(user) = users.get_mut(&email_key) else {
                return Ok(false);
            };
            let mut ok = false;
            if py::truthy_opt(user.get("totp_enabled")) {
                let secret = user
                    .get("totp_secret")
                    .filter(|v| py::truthy(v))
                    .map(py::str_of)
                    .unwrap_or_default();
                if let Some(step) = totp_match(&secret, otp.unwrap_or(""), last_step(user), None) {
                    if use_recovery_code(user, code) {
                        user.insert("totp_last".into(), json!(step));
                        ok = true;
                    }
                }
            } else if use_recovery_code(user, code) {
                ok = true;
            }
            if ok {
                user.insert("password".into(), json!(hash_password(new_password)));
                save_users(&users)?;
            }
            Ok(ok)
        })?;
        if !ok {
            record_failure(&email_key)?;
        }
        Ok(ok)
    })?;
    if !ok {
        return Err(bad_request(
            "Email, recovery code or authentication code is not correct",
        ));
    }
    clear_failures(&email_key)
}

pub fn account_uses_totp(email: &str) -> AppResult<bool> {
    let users = load_users()?;
    Ok(users
        .get(&py::strip(email).to_lowercase())
        .is_some_and(|u| py::truthy_opt(u.get("totp_enabled"))))
}

/// Re-checks the password of a signed-in user before a sensitive change (400, not 401).
pub fn confirm_password(email: &str, password: &str) -> AppResult<()> {
    match authenticate_user(email, password, None, false) {
        Ok(_) => Ok(()),
        Err(err) if err.status() == 401 => Err(bad_request("Password is incorrect")),
        Err(err) => Err(err),
    }
}

pub fn verify_current_totp(email: &str, code: &str) -> AppResult<()> {
    let ok = docstore::with_lock(USERS_DOC, || -> AppResult<bool> {
        let mut users = load_users()?;
        let Some(user) = users.get_mut(&py::strip(email).to_lowercase()) else {
            return Ok(false);
        };
        let secret = user
            .get("totp_secret")
            .filter(|v| py::truthy(v))
            .map(py::str_of)
            .unwrap_or_default();
        let Some(step) = totp_match(&secret, code, last_step(user), None) else {
            return Ok(false);
        };
        user.insert("totp_last".into(), json!(step));
        save_users(&users)?;
        Ok(true)
    })?;
    if ok {
        Ok(())
    } else {
        Err(bad_request("The authentication code is not correct"))
    }
}

// --------------------------------------------------------------------------- reset by email

/// At most `RESET_MAILS_PER_HOUR` reset mails per address (shared across instances).
pub fn allow_reset_email(email: &str) -> AppResult<bool> {
    allow_hourly(
        &format!("reset:{}", py::strip(email).to_lowercase()),
        RESET_MAILS_PER_HOUR,
    )
}

/// Signed, 30-minute, single-use link token (it dies once the password changes).
pub fn make_reset_token(email: &str) -> AppResult<Option<String>> {
    let users = load_users()?;
    let Some(user) = users.get(&py::strip(email).to_lowercase()) else {
        return Ok(None);
    };
    let payload = json!({
        "email": user["email"], "exp": now_secs() + RESET_TTL, "fp": credential_fingerprint(user), "purpose": "reset",
    });
    let encoded = encode_payload(&payload);
    Ok(Some(format!("{encoded}.{}", sign(&encoded))))
}

pub fn reset_with_token(token: &str, new_password: &str) -> AppResult<String> {
    check_new_password(new_password)?;
    let invalid = || bad_request("This reset link is invalid or has expired");
    let (encoded, signature) = token.rsplit_once('.').ok_or_else(invalid)?;
    if !compare_digest(signature.as_bytes(), sign(encoded).as_bytes()) {
        return Err(invalid());
    }
    let payload = decode_payload(encoded).map_err(|_| invalid())?;
    let fresh = exp_of(&payload).is_some_and(|exp| exp >= py::time_now());
    if payload.get("purpose").and_then(Value::as_str) != Some("reset") || !fresh {
        return Err(invalid());
    }
    let email_key = match payload.get("email") {
        Some(v) if py::truthy(v) => py::strip(&py::str_of(v)).to_lowercase(),
        _ => String::new(),
    };
    let fp = payload
        .get("fp")
        .map(py::str_of)
        .unwrap_or_else(|| "None".into());
    let email = docstore::with_lock(USERS_DOC, || {
        let mut users = load_users()?;
        let user = users.get_mut(&email_key).ok_or_else(invalid)?;
        if !compare_digest(fp.as_bytes(), credential_fingerprint(user).as_bytes()) {
            return Err(invalid());
        }
        user.insert("password".into(), json!(hash_password(new_password)));
        let email = str_field(user, "email").to_string();
        save_users(&users)?;
        Ok(email)
    })?;
    clear_failures(&email_key)?;
    Ok(email)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of tests/test_regressions.py::test_throttle_table_is_bounded: what
    // `_record_failure` does for 200 accounts with `_MAX_TRACKED_KEYS` patched to 50.
    #[test]
    fn throttle_table_is_bounded() {
        let mut data = Throttle::new();
        for i in 0..200 {
            let now = py::time_now() + i as f64 * 1e-3;
            let mut current = live_bounded(data, now, 50);
            current
                .entry(format!("user{i}@example.com"))
                .or_default()
                .push(now);
            data = live_bounded(current, now, 50);
            assert!(data.len() <= 50);
        }
        assert!(!data.is_empty() && data.len() <= 50);
        assert!(data.contains_key("user199@example.com"));
    }

    #[test]
    fn password_formats() {
        let h = hash_password("correct-horse-1");
        assert!(h.starts_with("pbkdf2_sha256$600000$") && verify_password("correct-horse-1", &h));
        assert!(!verify_password("wrong", &h) && !needs_rehash(&h));
        // Python: hashlib.sha256(("c18ef9cb596f199c" + "old-password-1").encode()).hexdigest()
        let salt = "c18ef9cb596f199c";
        let legacy = format!(
            "sha256${salt}${}",
            secrets::hex(&Sha256::digest(format!("{salt}old-password-1").as_bytes()))
        );
        assert!(verify_password("old-password-1", &legacy) && needs_rehash(&legacy));
        assert!(verify_password("plain", "plain") && needs_rehash("plain"));
        assert!(needs_rehash("pbkdf2_sha256$1000$00$00"));
        // A known PBKDF2 vector from Python: hashlib.pbkdf2_hmac("sha256", b"pw", bytes.fromhex("00ff"), 1000).hex()
        assert_eq!(
            pbkdf2_hex(b"pw", &[0, 255], 1000),
            "501e483deb56a463a8a175c1f97f18673b8b362fbd8da251f517630cbc4c44f5"
        );
    }

    #[test]
    fn totp_rfc6238_vector() {
        // RFC 6238 SHA1 secret "12345678901234567890" at T=59 s → 94287082 (8 digits) → 287082.
        let secret = data_encoding::BASE32.encode(b"12345678901234567890");
        assert_eq!(totp_at(&secret, 59 / 30).as_deref(), Some("287082"));
        assert_eq!(totp_match(&secret, "287 082", -1, Some(59.0)), Some(1));
        assert_eq!(totp_match(&secret, "287082", 1, Some(59.0)), None);
    }

    #[test]
    fn emails_and_quotes() {
        assert_eq!(normalize_email(" a@b ").unwrap(), "a@b");
        assert!(
            normalize_email("a@b@c").is_err()
                && normalize_email("a b@c").is_err()
                && normalize_email("x").is_err()
        );
        assert_eq!(
            url_quote("Soil Boring Ops:a@b.c"),
            "Soil%20Boring%20Ops%3Aa%40b.c"
        );
        assert_eq!(clean_code("abcd-efgh-2345"), "ABCDEFGH2345");
        let stored = hash_recovery("ABCD-EFGH-2345");
        assert!(recovery_matches("abcd efgh 2345", &stored));
    }
}
