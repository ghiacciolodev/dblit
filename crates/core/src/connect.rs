//! Opening database files in read-only mode.
//!
//! Read only is enforced by the engine itself (SQLite `mode=ro` plus `query_only`, DuckDB
//! `access_mode = READ_ONLY`). The query guard comes later as an extra layer, not as a
//! replacement.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

use crate::dialect::Dialect;

/// The plan caps every database at four pooled connections: enough for a query, an EXPLAIN and
/// introspection at once, without hogging a shared server later.
const MAX_CONNECTIONS: u32 = 4;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Sqlite,
    Duckdb,
}

impl FileKind {
    #[must_use]
    pub fn dialect(self) -> Dialect {
        match self {
            Self::Sqlite => Dialect::Sqlite,
            Self::Duckdb => Dialect::Duckdb,
        }
    }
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
}

pub(crate) struct DuckdbHandle {
    // duckdb::Connection is not Sync; one connection behind a mutex is enough for a local file.
    pub(crate) conn: Arc<Mutex<duckdb::Connection>>,
    /// Taken at open time: interrupting must not wait for the mutex the running query holds.
    pub(crate) interrupt: Arc<duckdb::InterruptHandle>,
}

/// An open database file. Dropping it closes the connections.
pub struct FileDatabase {
    path: PathBuf,
    kind: FileKind,
    engine: Engine,
}

impl std::fmt::Debug for FileDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileDatabase")
            .field("path", &self.path)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl FileDatabase {
    /// Opens `path` read-only. The format comes from the file header, not the extension, since
    /// both engines accept any file name.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read, is neither SQLite nor DuckDB, or the engine refuses it.
    pub async fn open(path: &Path) -> Result<Self, OpenError> {
        let kind = detect_kind(path)?;
        let engine = match kind {
            FileKind::Sqlite => Engine::Sqlite(open_sqlite(path).await?),
            FileKind::Duckdb => {
                let owned = path.to_path_buf();
                let conn = tokio::task::spawn_blocking(move || open_duckdb(&owned))
                    .await
                    .map_err(|_| OpenError::Interrupted)??;
                let interrupt = conn.interrupt_handle();
                Engine::Duckdb(DuckdbHandle {
                    conn: Arc::new(Mutex::new(conn)),
                    interrupt,
                })
            }
        };
        Ok(Self {
            path: path.to_path_buf(),
            kind,
            engine,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn kind(&self) -> FileKind {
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
        .enable_autoload_extension(false)?;
    duckdb::Connection::open_with_flags(path, config)
}

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
/// DuckDB writes its magic bytes after an 8-byte checksum at the start of the file.
const DUCKDB_MAGIC: &[u8; 4] = b"DUCK";

fn detect_kind(path: &Path) -> Result<FileKind, OpenError> {
    let read_error = |source| OpenError::Read {
        path: path.to_path_buf(),
        source,
    };
    let mut header = [0u8; 16];
    let mut file = std::fs::File::open(path).map_err(read_error)?;
    let read = file.read(&mut header).map_err(read_error)?;
    let header = &header[..read];

    if header.starts_with(SQLITE_MAGIC) {
        Ok(FileKind::Sqlite)
    } else if header.get(8..12) == Some(DUCKDB_MAGIC.as_slice()) {
        Ok(FileKind::Duckdb)
    } else {
        Err(OpenError::UnknownFormat(path.to_path_buf()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{duckdb_fixture, sqlite_fixture};

    #[tokio::test]
    async fn sqlite_file_is_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(dir.path(), "CREATE TABLE t (id INTEGER PRIMARY KEY);").await;

        let db = FileDatabase::open(&path).await.unwrap();
        assert_eq!(db.kind(), FileKind::Sqlite);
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

        let db = FileDatabase::open(&path).await.unwrap();
        assert_eq!(db.kind(), FileKind::Duckdb);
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
            FileDatabase::open(&path).await,
            Err(OpenError::UnknownFormat(_))
        ));
    }
}
