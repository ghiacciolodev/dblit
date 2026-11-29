//! Opening databases read-only: local files and Postgres or MySQL servers.
//!
//! Read only is enforced by the engine itself, below the query guard: SQLite `mode=ro` plus
//! `query_only`, DuckDB `access_mode = READ_ONLY`, a read-only default transaction on Postgres
//! and a read-only session on MySQL. The guard is an extra layer, not a replacement.

mod privileges;
mod profile;
mod server;
pub mod ssh;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use secrecy::SecretString;
use serde::Serialize;
use sqlx::mysql::MySqlPool;
use sqlx::postgres::PgPool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

use crate::dialect::Dialect;

pub use privileges::WriteAccess;
pub use profile::{ConnectionProfile, ServerEngine, TlsMode, TlsSettings};
pub use server::{ConnectError, ServerInfo};

/// The plan caps every database at four pooled connections: enough for a query, its cancel
/// request and introspection at once, without hogging a shared server.
const MAX_CONNECTIONS: u32 = 4;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum DbKind {
    Sqlite,
    Duckdb,
    Postgres,
    Mysql,
}

impl DbKind {
    #[must_use]
    pub fn dialect(self) -> Dialect {
        match self {
            Self::Sqlite => Dialect::Sqlite,
            Self::Duckdb => Dialect::Duckdb,
            Self::Postgres => Dialect::Postgres,
            Self::Mysql => Dialect::Mysql,
        }
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Duckdb => "duckdb",
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
        }
    }
}

/// How long a statement may run, set on the server too so a lost client cannot leave a query
/// running.
#[derive(Debug, Clone, Copy)]
pub struct ServerLimits {
    pub statement_timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0} is not a SQLite or DuckDB database")]
    UnknownFormat(PathBuf),
    #[error("SQLite could not open the file: {0}")]
    Sqlite(#[from] sqlx::Error),
    #[error("DuckDB could not open the file: {0}")]
    Duckdb(#[from] duckdb::Error),
    #[error("opening the file was interrupted")]
    Interrupted,
}

pub(crate) enum Engine {
    Sqlite(SqlitePool),
    Duckdb(DuckdbHandle),
    Postgres(PgPool),
    Mysql(MySqlPool),
}

pub(crate) struct DuckdbHandle {
    // duckdb::Connection is not Sync; one connection behind a mutex is enough for a local file.
    pub(crate) conn: Arc<Mutex<duckdb::Connection>>,
    /// Taken at open time: interrupting must not wait for the mutex the running query holds.
    pub(crate) interrupt: Arc<duckdb::InterruptHandle>,
}

/// An open database. Dropping it closes the connections.
pub struct Database {
    kind: DbKind,
    engine: Engine,
    /// The SSH tunnel the connections go through; it closes when the database does.
    _tunnel: Option<ssh::Tunnel>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Database {
    /// Opens a database file read-only. The format comes from the file header, not the
    /// extension, since both engines accept any file name.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read, is neither SQLite nor DuckDB, or the engine refuses it.
    pub async fn open_file(path: &Path) -> Result<Self, OpenError> {
        let kind = detect_kind(path)?;
        let engine = if kind == DbKind::Sqlite {
            Engine::Sqlite(open_sqlite(path).await?)
        } else {
            let owned = path.to_path_buf();
            let conn = tokio::task::spawn_blocking(move || open_duckdb(&owned))
                .await
                .map_err(|_| OpenError::Interrupted)??;
            let interrupt = conn.interrupt_handle();
            Engine::Duckdb(DuckdbHandle {
                conn: Arc::new(Mutex::new(conn)),
                interrupt,
            })
        };
        Ok(Self {
            kind,
            engine,
            _tunnel: None,
        })
    }

    /// Connects to a Postgres or MySQL server in a read-only session and reports what the
    /// connection looks like: version, encryption, and whether the user could write.
    ///
    /// # Errors
    ///
    /// Fails when the server cannot be reached, refuses the login or the TLS check fails. The
    /// message never contains the password.
    pub async fn connect(
        profile: &ConnectionProfile,
        password: Option<&SecretString>,
        limits: ServerLimits,
    ) -> Result<(Self, ServerInfo), ConnectError> {
        profile.validate().map_err(ConnectError::Invalid)?;
        let (engine, info) = server::connect(profile, password, limits).await?;
        let kind = match profile.engine {
            ServerEngine::Postgres => DbKind::Postgres,
            ServerEngine::Mysql => DbKind::Mysql,
        };
        Ok((
            Self {
                kind,
                engine,
                _tunnel: None,
            },
            info,
        ))
    }

    /// Connects through an open SSH tunnel: the drivers talk to its local port, and the tunnel
    /// carries the traffic to `profile.host` as the bastion sees it.
    ///
    /// The server's TLS certificate names its real host, never `127.0.0.1`, so it cannot be
    /// verified at the tunnel's end: `verify` is refused, `auto` uses TLS when the server offers
    /// it. The bastion's own key is always verified.
    ///
    /// # Errors
    ///
    /// As [`Database::connect`], and for a profile that asks to verify the certificate.
    pub async fn connect_tunnelled(
        profile: &ConnectionProfile,
        password: Option<&SecretString>,
        limits: ServerLimits,
        tunnel: ssh::Tunnel,
    ) -> Result<(Self, ServerInfo), ConnectError> {
        profile.validate().map_err(ConnectError::Invalid)?;
        if profile.tls.mode == TlsMode::Verify {
            return Err(ConnectError::Invalid(
                "the certificate cannot be verified through an SSH tunnel, as it names the \
                 server and not the tunnel: choose TLS \"auto\" or \"no verification\"; the \
                 tunnel itself is encrypted and the bastion's key is checked"
                    .into(),
            ));
        }
        let mut local = profile.clone();
        "127.0.0.1".clone_into(&mut local.host);
        local.port = tunnel.local_port;
        local.ssh = None;
        let (engine, info) = server::connect(&local, password, limits).await?;
        let kind = match profile.engine {
            ServerEngine::Postgres => DbKind::Postgres,
            ServerEngine::Mysql => DbKind::Mysql,
        };
        Ok((
            Self {
                kind,
                engine,
                _tunnel: Some(tunnel),
            },
            info,
        ))
    }

    #[must_use]
    pub fn kind(&self) -> DbKind {
        self.kind
    }

    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }
}

async fn open_sqlite(path: &Path) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false)
        // Second barrier inside SQLite: even a statement that slipped past every check is
        // refused before it touches the file.
        .pragma("query_only", "ON")
        .busy_timeout(BUSY_TIMEOUT);
    SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .connect_with(options)
        .await
}

fn open_duckdb(path: &Path) -> Result<duckdb::Connection, duckdb::Error> {
    let config = duckdb::Config::default()
        .access_mode(duckdb::AccessMode::ReadOnly)?
        // No file reads outside the database (read_csv, ATTACH ...) and no extension downloads.
        .enable_external_access(false)?
        .enable_autoload_extension(false)?
        // No SET can change any of this afterwards, nor point spill files somewhere else.
        .with("lock_configuration", "true")?;
    duckdb::Connection::open_with_flags(path, config)
}

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
/// DuckDB writes its magic bytes after an 8-byte checksum at the start of the file.
const DUCKDB_MAGIC: &[u8; 4] = b"DUCK";

fn detect_kind(path: &Path) -> Result<DbKind, OpenError> {
    let read_error = |source| OpenError::Read {
        path: path.to_path_buf(),
        source,
    };
    let mut header = [0u8; 16];
    let mut file = std::fs::File::open(path).map_err(read_error)?;
    let read = file.read(&mut header).map_err(read_error)?;
    let header = &header[..read];

    if header.starts_with(SQLITE_MAGIC) {
        Ok(DbKind::Sqlite)
    } else if header.get(8..12) == Some(DUCKDB_MAGIC.as_slice()) {
        Ok(DbKind::Duckdb)
    } else {
        Err(OpenError::UnknownFormat(path.to_path_buf()))
    }
}

/// For integration tests only: runs a statement on the database's own pool, bypassing the guard,
/// to prove the read-only session refuses writes on its own.
///
/// # Errors
///
/// Returns the engine's error, which is the expected outcome for any write.
#[cfg(feature = "integration")]
pub async fn execute_unguarded_for_tests(db: &Database, sql: &str) -> Result<(), String> {
    use sqlx::AssertSqlSafe;
    let sql = AssertSqlSafe(sql.to_owned());
    match db.engine() {
        Engine::Postgres(pool) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
        Engine::Mysql(pool) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
        Engine::Sqlite(pool) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
        Engine::Duckdb(_) => return Err("not used for DuckDB".into()),
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{duckdb_fixture, sqlite_fixture};

    #[tokio::test]
    async fn sqlite_file_is_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(dir.path(), "CREATE TABLE t (id INTEGER PRIMARY KEY);").await;

        let db = Database::open_file(&path).await.unwrap();
        assert_eq!(db.kind(), DbKind::Sqlite);
        let Engine::Sqlite(pool) = db.engine() else {
            panic!("expected SQLite")
        };
        let write = sqlx::query("INSERT INTO t (id) VALUES (1)")
            .execute(pool)
            .await;
        assert!(
            write.is_err(),
            "a write went through a read-only connection"
        );
    }

    #[tokio::test]
    async fn duckdb_file_is_read_only_and_offline() {
        let dir = tempfile::tempdir().unwrap();
        let path = duckdb_fixture(dir.path(), "CREATE TABLE t (id INTEGER PRIMARY KEY);");

        let db = Database::open_file(&path).await.unwrap();
        assert_eq!(db.kind(), DbKind::Duckdb);
        let Engine::Duckdb(DuckdbHandle { conn, .. }) = db.engine() else {
            panic!("expected DuckDB")
        };
        let conn = conn.lock().unwrap();
        assert!(conn.execute_batch("INSERT INTO t VALUES (1)").is_err());
        let outside = dir.path().join("x.csv");
        std::fs::write(&outside, "a\n1\n").unwrap();
        let read_outside =
            conn.execute_batch(&format!("SELECT * FROM read_csv('{}')", outside.display()));
        assert!(
            read_outside.is_err(),
            "DuckDB read a file outside the database"
        );
    }

    #[tokio::test]
    async fn unknown_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "hello").unwrap();
        assert!(matches!(
            Database::open_file(&path).await,
            Err(OpenError::UnknownFormat(_))
        ));
    }
}
