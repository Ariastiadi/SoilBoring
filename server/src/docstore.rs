//! Where the app keeps its documents (port of `docstore.py`).
//!
//! * Default: plain files in `DATA_DIR` (Docker, a VM, local development).
//! * With `DATABASE_URL` (or `POSTGRES_URL`) set to a `postgres://` URL: one row per document in
//!   the table `soilboring_documents` (name, content, updated_at), shared with the Python server.
//!
//! The rest of the server only uses [`read_text`], [`write_text`], [`list_prefix`], [`delete`] and
//! [`with_lock`]. A lock covers a whole read-modify-write: a re-entrant process lock per name for
//! files, a Postgres advisory lock (`pg_advisory_xact_lock(hashtext('soilboring_documents:<name>'))`,
//! held until the transaction commits) for the database. Inside a lock every document operation
//! of the same thread runs in that transaction; a closure that returns `Err` rolls it back.
//!
//! The API is synchronous on purpose (like the Python one): call it from blocking code, i.e.
//! inside [`crate::error::blocking`], never directly from an async handler.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use deadpool_postgres::{Manager, ManagerConfig, Object, Pool, RecyclingMethod, Runtime};
use parking_lot::{Mutex, ReentrantMutex};
use serde_json::{Map, Value};
use tokio_postgres::types::Type;

pub const TABLE: &str = "soilboring_documents";

#[derive(Debug, Clone, thiserror::Error)]
pub enum StoreError {
    #[error("document store I/O error: {0}")]
    Io(String),
    #[error("database error: {0}")]
    Db(String),
    #[error("invalid document name {0:?}")]
    BadName(String),
    #[error("document store is not initialised")]
    NotInitialised,
}

impl From<std::io::Error> for StoreError {
    fn from(err: std::io::Error) -> Self {
        StoreError::Io(err.to_string())
    }
}

impl From<tokio_postgres::Error> for StoreError {
    fn from(err: tokio_postgres::Error) -> Self {
        StoreError::Db(error_chain(&err))
    }
}

/// An error with its causes ("error connecting to server: <why>"), so logs show the real reason.
fn error_chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        let part = cause.to_string();
        if !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = cause.source();
    }
    text
}

pub type StoreResult<T> = Result<T, StoreError>;

// --------------------------------------------------------------------------- setup

struct Pg {
    pool: Pool,
    rt: tokio::runtime::Handle,
    schema_ready: AtomicBool,
    schema_guard: Mutex<()>,
}

enum Backend {
    Files,
    Pg(Pg),
}

struct Store {
    data_path: PathBuf,
    on_vercel: bool,
    backend: Backend,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// The settings `docstore.py` reads at import time.
#[derive(Debug, Clone)]
pub struct StoreSettings {
    pub database_url: String,
    pub data_path: PathBuf,
    pub on_vercel: bool,
    pub pool_size: usize,
}

impl StoreSettings {
    pub fn from_env() -> Self {
        let url = std::env::var("DATABASE_URL")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("POSTGRES_URL").ok())
            .unwrap_or_default();
        let on_vercel = std::env::var("VERCEL").is_ok_and(|v| !v.is_empty());
        let data_path = match std::env::var("DATA_DIR") {
            Ok(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ if on_vercel => PathBuf::from("/tmp/soilboring-data"),
            _ => PathBuf::from("data"),
        };
        let pool_size = std::env::var("DB_POOL_SIZE")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(5);
        StoreSettings {
            database_url: crate::py::strip(&url).to_string(),
            data_path,
            on_vercel,
            pool_size,
        }
    }

    pub fn use_database(&self) -> bool {
        self.database_url.starts_with("postgres://")
            || self.database_url.starts_with("postgresql://")
    }
}

/// Opens the store. Must run inside a tokio runtime when a database URL is set (the handle is
/// kept to run the queries from blocking threads). A second call is ignored.
pub fn init(settings: &StoreSettings) -> StoreResult<()> {
    if STORE.get().is_some() {
        return Ok(());
    }
    let backend = if settings.use_database() {
        Backend::Pg(Pg {
            pool: make_pool(&settings.database_url, settings.pool_size)?,
            rt: tokio::runtime::Handle::try_current()
                .map_err(|_| StoreError::Db("the database needs a tokio runtime".into()))?,
            schema_ready: AtomicBool::new(false),
            schema_guard: Mutex::new(()),
        })
    } else {
        fs::create_dir_all(&settings.data_path)?;
        Backend::Files
    };
    let _ = STORE.set(Store {
        data_path: settings.data_path.clone(),
        on_vercel: settings.on_vercel,
        backend,
    });
    Ok(())
}

fn store() -> StoreResult<&'static Store> {
    STORE.get().ok_or(StoreError::NotInitialised)
}

/// True when the documents live in Postgres.
pub fn use_database() -> bool {
    matches!(STORE.get().map(|s| &s.backend), Some(Backend::Pg(_)))
}

/// True on Vercel (`VERCEL` set).
pub fn on_vercel() -> bool {
    STORE.get().is_some_and(|s| s.on_vercel)
}

/// The data folder (file mode).
pub fn data_path() -> PathBuf {
    STORE
        .get()
        .map(|s| s.data_path.clone())
        .unwrap_or_else(|| PathBuf::from("data"))
}

fn make_pool(url: &str, size: usize) -> StoreResult<Pool> {
    let mut config: tokio_postgres::Config = url
        .parse()
        .map_err(|e: tokio_postgres::Error| StoreError::Db(e.to_string()))?;
    if config.get_connect_timeout().is_none() {
        config.connect_timeout(Duration::from_secs(10));
    }
    prefer_ipv4(&mut config);
    // Hosted URLs (Neon) often carry `channel_binding=require`, but their connection poolers
    // answer with plain SCRAM, which libpq accepts there and this driver refuses ("server did
    // not use channel binding"). The connection is still TLS with the server certificate and
    // host name verified (stricter than libpq's `sslmode=require`), so use binding when offered.
    if config.get_channel_binding() == tokio_postgres::config::ChannelBinding::Require {
        config.channel_binding(tokio_postgres::config::ChannelBinding::Prefer);
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| StoreError::Db(e.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config);
    // Hosted databases close idle connections (Neon suspends after a few minutes): each
    // connection is tested before use (Verified) and idle ones are dropped early (see `get`).
    let manager = Manager::from_config(
        config,
        tls,
        ManagerConfig {
            recycling_method: RecyclingMethod::Verified,
        },
    );
    Pool::builder(manager)
        .max_size(size.max(1))
        .runtime(Runtime::Tokio1)
        .build()
        .map_err(|e| StoreError::Db(e.to_string()))
}

/// Serverless hosts (Vercel functions) often have no IPv6 route, while hosted databases publish
/// both address families: connecting to the IPv6 address first then fails with "Cannot assign
/// requested address". Pin each host to an IPv4 address when it has one (libpq falls back the
/// same way); the host name is still used for TLS (SNI and certificate check).
fn prefer_ipv4(config: &mut tokio_postgres::Config) {
    use std::net::ToSocketAddrs;
    if !config.get_hostaddrs().is_empty() {
        return;
    }
    let ports = config.get_ports().to_vec();
    let mut addrs = Vec::new();
    for (i, host) in config.get_hosts().iter().enumerate() {
        let tokio_postgres::config::Host::Tcp(name) = host else {
            return; // unix sockets: nothing to resolve
        };
        let port = ports
            .get(i)
            .or_else(|| ports.first())
            .copied()
            .unwrap_or(5432);
        let Ok(resolved) = (name.as_str(), port).to_socket_addrs() else {
            return; // let the driver resolve and report the error itself
        };
        let Some(v4) = resolved.map(|a| a.ip()).find(|ip| ip.is_ipv4()) else {
            return; // IPv6 only: keep the driver's own resolution
        };
        addrs.push(v4);
    }
    for ip in addrs {
        config.hostaddr(ip);
    }
}

// --------------------------------------------------------------------------- files

fn file_locks() -> &'static Mutex<HashMap<String, Arc<ReentrantMutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<ReentrantMutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The file of a document; names that would leave the data folder are refused.
pub fn path_for(name: &str) -> StoreResult<PathBuf> {
    let rel = Path::new(name);
    let ok = !name.is_empty()
        && !name.contains('\0')
        && rel.components().all(|c| matches!(c, Component::Normal(_)));
    if !ok {
        return Err(StoreError::BadName(name.to_string()));
    }
    Ok(store()?.data_path.join(rel))
}

/// Writes `content` to `path` atomically (never leaves a partial file). `private` files
/// (users.json, the token secret) are 0600; others keep their permissions (new ones 0666 less umask).
pub fn atomic_write_file(path: &Path, content: &str, private: bool) -> StoreResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| StoreError::BadName(path.display().to_string()))?;
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{file_name}.{}.tmp", crate::secrets::token_hex(6)));
    let existing_mode = file_mode(path);
    let result = (|| -> StoreResult<()> {
        let mut handle = create_new_file(&tmp)?;
        handle.write_all(content.as_bytes())?;
        handle.flush()?;
        handle.sync_all()?;
        drop(handle);
        if private {
            set_mode(&tmp, 0o600)?;
        } else if let Some(mode) = existing_mode {
            set_mode(&tmp, mode)?;
        }
        match_owner(&tmp, path);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The permission bits of an existing file.
#[cfg(unix)]
fn file_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

/// A new file (never an existing one), mode 0666 less umask.
#[cfg(unix)]
fn create_new_file(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o666)
        .open(path)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

// Windows (local development only) has no permission bits: the data folder's access list applies.
#[cfg(not(unix))]
fn file_mode(_path: &Path) -> Option<u32> {
    None
}

#[cfg(not(unix))]
fn create_new_file(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn match_owner(_tmp: &Path, _path: &Path) {}

/// When running as root (e.g. the CLI in a container), give the new file to the owner of the
/// data folder, so the unprivileged server can still read it.
#[cfg(unix)]
fn match_owner(tmp: &Path, path: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = fs::metadata(tmp) else { return };
    if me.uid() != 0 {
        return;
    }
    let owner =
        fs::metadata(path).or_else(|_| fs::metadata(path.parent().unwrap_or(Path::new("."))));
    if let Ok(owner) = owner {
        let _ = std::os::unix::fs::chown(tmp, Some(owner.uid()), Some(owner.gid()));
    }
}

fn decode_text(bytes: Vec<u8>) -> StoreResult<String> {
    let text = String::from_utf8(bytes).map_err(|e| StoreError::Io(format!("not UTF-8: {e}")))?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

// --------------------------------------------------------------------------- postgres

struct Tx {
    client: Object,
    locks: HashSet<String>,
}

thread_local! {
    /// The connection of the transaction that holds a lock on this thread.
    static CURRENT: RefCell<Option<Tx>> = const { RefCell::new(None) };
}

impl Pg {
    fn block<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.rt.block_on(fut)
    }

    /// A pooled connection; the table is created on first use.
    fn get(&self) -> StoreResult<Object> {
        self.pool
            .retain(|_, metrics| metrics.last_used() < Duration::from_secs(240));
        let client = self
            .block(self.pool.get())
            .map_err(|e| StoreError::Db(error_chain(&e)))?;
        self.ensure_schema(&client)?;
        Ok(client)
    }

    fn ensure_schema(&self, client: &Object) -> StoreResult<()> {
        if self.schema_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        let _guard = self.schema_guard.lock();
        if self.schema_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        // Serialise CREATE TABLE between processes starting at the same time.
        let sql = format!(
            "CREATE TABLE IF NOT EXISTS {TABLE} (name text PRIMARY KEY, content text NOT NULL, \
             updated_at timestamptz NOT NULL DEFAULT now())"
        );
        let result = self.block(async {
            client.batch_execute("BEGIN").await?;
            client
                .query_typed(
                    "SELECT pg_advisory_xact_lock(hashtext($1))",
                    &[(&format!("{TABLE}:schema"), Type::TEXT)],
                )
                .await?;
            client.batch_execute(&sql).await?;
            client.batch_execute("COMMIT").await
        });
        if let Err(err) = result {
            let _ = self.block(client.batch_execute("ROLLBACK"));
            return Err(err.into());
        }
        self.schema_ready.store(true, Ordering::Release);
        Ok(())
    }

    /// Runs `f` with the locked transaction's connection if this thread holds one, else with a
    /// pooled connection in autocommit mode.
    fn with_client<T>(
        &self,
        f: impl FnOnce(&Pg, &tokio_postgres::Client) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let in_tx = CURRENT.with(|c| c.borrow().is_some());
        if in_tx {
            return CURRENT.with(|c| {
                let borrowed = c.borrow();
                match borrowed.as_ref() {
                    Some(tx) => f(self, &tx.client),
                    None => Err(StoreError::Db("transaction vanished".into())),
                }
            });
        }
        let client = self.get()?;
        f(self, &client)
    }
}

fn advisory_lock(pg: &Pg, client: &tokio_postgres::Client, name: &str) -> StoreResult<()> {
    let key = format!("{TABLE}:{name}");
    pg.block(client.query_typed(
        "SELECT pg_advisory_xact_lock(hashtext($1))",
        &[(&key, Type::TEXT)],
    ))?;
    Ok(())
}

/// Discards the transaction of this thread if the closure panicked (the connection is closed,
/// so nothing half-done is committed or returned to the pool).
struct TxGuard;

impl Drop for TxGuard {
    fn drop(&mut self) {
        if let Some(tx) = CURRENT.with(|c| c.borrow_mut().take()) {
            let _ = Object::take(tx.client);
        }
    }
}

// --------------------------------------------------------------------------- public API

/// The document's text, or `None` when it does not exist yet (a leading BOM is dropped).
pub fn read_text(name: &str) -> StoreResult<Option<String>> {
    let st = store()?;
    match &st.backend {
        Backend::Files => {
            let path = path_for(name)?;
            match fs::read(&path) {
                Ok(bytes) => decode_text(bytes).map(Some),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) if err.kind() == std::io::ErrorKind::IsADirectory => Ok(None),
                Err(err) => Err(err.into()),
            }
        }
        Backend::Pg(pg) => pg.with_client(|pg, client| {
            let rows = pg.block(client.query_typed(
                &format!("SELECT content FROM {TABLE} WHERE name = $1"),
                &[(&name, Type::TEXT)],
            ))?;
            Ok(rows.first().map(|row| {
                let text: String = row.get(0);
                match text.strip_prefix('\u{feff}') {
                    Some(rest) => rest.to_string(),
                    None => text,
                }
            }))
        }),
    }
}

/// Stores a document (`private`: owner-only file permissions in file mode).
pub fn write_text(name: &str, content: &str, private: bool) -> StoreResult<()> {
    let st = store()?;
    match &st.backend {
        Backend::Files => atomic_write_file(&path_for(name)?, content, private),
        Backend::Pg(pg) => pg.with_client(|pg, client| {
            pg.block(client.query_typed(
                &format!(
                    "INSERT INTO {TABLE} (name, content, updated_at) VALUES ($1, $2, now()) \
                     ON CONFLICT (name) DO UPDATE SET content = EXCLUDED.content, updated_at = now()"
                ),
                &[(&name, Type::TEXT), (&content, Type::TEXT)],
            ))?;
            Ok(())
        }),
    }
}

/// Every document whose name starts with `prefix` (name → text), sorted by name. Used for
/// records kept one document each, e.g. `rec/clients/<id>.json`.
pub fn list_prefix(prefix: &str) -> StoreResult<Map<String, Value>> {
    let st = store()?;
    let mut out = Map::new();
    match &st.backend {
        Backend::Files => {
            let folder = if prefix.ends_with('/') {
                path_for(prefix.trim_end_matches('/'))?
            } else {
                match path_for(prefix)?.parent() {
                    Some(p) => p.to_path_buf(),
                    None => return Ok(out),
                }
            };
            let Ok(entries) = fs::read_dir(&folder) else {
                return Ok(out);
            };
            let mut paths: Vec<PathBuf> =
                entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
            paths.sort();
            for path in paths {
                let Ok(rel) = path.strip_prefix(&st.data_path) else {
                    continue;
                };
                let name = rel
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                let hidden = path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'));
                if path.is_file() && name.starts_with(prefix) && !hidden {
                    let text = String::from_utf8(fs::read(&path)?)
                        .map_err(|e| StoreError::Io(e.to_string()))?;
                    out.insert(name, Value::String(text));
                }
            }
        }
        Backend::Pg(pg) => {
            let escaped = prefix
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
                + "%";
            let rows = pg.with_client(|pg, client| {
                Ok(pg.block(client.query_typed(
                    &format!("SELECT name, content FROM {TABLE} WHERE name LIKE $1 ORDER BY name"),
                    &[(&escaped, Type::TEXT)],
                ))?)
            })?;
            for row in rows {
                let name: String = row.get(0);
                let content: String = row.get(1);
                out.insert(name, Value::String(content));
            }
        }
    }
    Ok(out)
}

/// Removes a document (no error when it does not exist).
pub fn delete(name: &str) -> StoreResult<()> {
    let st = store()?;
    match &st.backend {
        Backend::Files => match fs::remove_file(path_for(name)?) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        },
        Backend::Pg(pg) => pg.with_client(|pg, client| {
            pg.block(client.query_typed(
                &format!("DELETE FROM {TABLE} WHERE name = $1"),
                &[(&name, Type::TEXT)],
            ))?;
            Ok(())
        }),
    }
}

/// Holds an exclusive, re-entrant lock on one document for a read-modify-write.
///
/// In database mode the outermost lock opens a transaction that commits when `f` returns `Ok`
/// and rolls back when it returns `Err`; nested locks (any name) join that transaction. So a
/// failure that must be stored (e.g. a failed sign-in) is returned as a value from `f` and
/// turned into an error after the lock.
pub fn with_lock<T, E>(name: &str, f: impl FnOnce() -> Result<T, E>) -> Result<T, E>
where
    E: From<StoreError>,
{
    let st = store()?;
    match &st.backend {
        Backend::Files => {
            let lock = {
                let mut locks = file_locks().lock();
                locks
                    .entry(name.to_string())
                    .or_insert_with(|| Arc::new(ReentrantMutex::new(())))
                    .clone()
            };
            let _held = lock.lock();
            f()
        }
        Backend::Pg(pg) => {
            let nested = CURRENT.with(|c| c.borrow().as_ref().map(|tx| tx.locks.contains(name)));
            match nested {
                Some(true) => return f(),
                Some(false) => {
                    pg.with_client(|pg, client| advisory_lock(pg, client, name))?;
                    CURRENT.with(|c| {
                        if let Some(tx) = c.borrow_mut().as_mut() {
                            tx.locks.insert(name.to_string());
                        }
                    });
                    return f();
                }
                None => {}
            }
            let client = pg.get()?;
            let begun = pg
                .block(client.batch_execute("BEGIN"))
                .map_err(StoreError::from);
            if let Err(err) = begun.and_then(|_| advisory_lock(pg, &client, name)) {
                let _ = Object::take(client);
                return Err(err.into());
            }
            CURRENT.with(|c| {
                *c.borrow_mut() = Some(Tx {
                    client,
                    locks: HashSet::from([name.to_string()]),
                })
            });
            let guard = TxGuard;
            let result = f();
            let tx = CURRENT.with(|c| c.borrow_mut().take());
            drop(guard);
            let Some(tx) = tx else {
                return Err(StoreError::Db("transaction vanished".into()).into());
            };
            let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
            match pg.block(tx.client.batch_execute(end)) {
                Ok(()) => result,
                Err(err) => {
                    let _ = Object::take(tx.client);
                    match result {
                        Ok(_) => Err(StoreError::from(err).into()),
                        Err(e) => Err(e),
                    }
                }
            }
        }
    }
}

/// Removes every document (test helper; refuses to run outside the test suite).
pub fn reset_all_for_tests() -> StoreResult<()> {
    if !crate::config::testing() {
        return Err(StoreError::Io(
            "reset_all_for_tests() is only allowed in the test suite".into(),
        ));
    }
    let st = store()?;
    match &st.backend {
        Backend::Files => {
            let Ok(entries) = fs::read_dir(&st.data_path) else {
                return Ok(());
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
            Ok(())
        }
        Backend::Pg(pg) => pg.with_client(|pg, client| {
            pg.block(client.batch_execute(&format!("DELETE FROM {TABLE}")))?;
            Ok(())
        }),
    }
}

/// Opens a file store in a fresh temporary folder for the unit tests of this crate.
#[cfg(test)]
pub fn init_for_unit_tests() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "soilboring-unit-{}-{}",
            std::process::id(),
            crate::secrets::token_hex(4)
        ));
        let settings = StoreSettings {
            database_url: String::new(),
            data_path: dir,
            on_vercel: false,
            pool_size: 1,
        };
        init(&settings).expect("unit test store");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_round_trip_and_locks() {
        init_for_unit_tests();
        write_text("unit/a.json", "\u{feff}{\"a\":1}", false).unwrap();
        assert_eq!(
            read_text("unit/a.json").unwrap().as_deref(),
            Some("{\"a\":1}")
        );
        write_text("unit/b.json", "2", true).unwrap();
        let listed = list_prefix("unit/").unwrap();
        assert_eq!(
            listed.keys().collect::<Vec<_>>(),
            vec!["unit/a.json", "unit/b.json"]
        );
        let nested: Result<u32, StoreError> = with_lock("unit", || {
            with_lock("unit", || with_lock("other", || Ok::<u32, StoreError>(7)))
        });
        assert_eq!(nested.unwrap(), 7);
        delete("unit/a.json").unwrap();
        delete("unit/a.json").unwrap();
        assert_eq!(read_text("unit/a.json").unwrap(), None);
        assert!(path_for("../x").is_err() && path_for("/etc/passwd").is_err());
    }
}
