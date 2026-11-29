//! Running guarded queries: read-only, bounded in rows and time, cancellable.

mod duckdb;
mod server;
mod sqlite;
mod value;

use std::time::{Duration, Instant};

use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::connect::{Database, Engine};
use crate::guard::GuardedQuery;

pub use value::{Cell, CellKind};

/// Rows ready for the interface. Row-major arrays without keys: compact over IPC, and the
/// virtualised table reads rows one at a time anyway.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct QueryResult {
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Vec<Cell>>,
    /// The query had more rows than the configured maximum; only the first ones are here.
    pub truncated: bool,
    pub elapsed_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ResultColumn {
    pub name: String,
    pub kind: CellKind,
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("the query was cancelled")]
    Cancelled,
    #[error("the query took longer than {0:?} and was stopped")]
    Timeout(Duration),
    #[error("{0}")]
    Sqlite(sqlx::Error),
    #[error("{0}")]
    Duckdb(::duckdb::Error),
    #[error("{}", server_message(.0))]
    Server(sqlx::Error),
    #[error("the query stopped unexpectedly")]
    Interrupted,
}

impl ExecError {
    /// What kind of failure, for the log at `info`: the message itself can quote a value from
    /// the data, so it is logged only at `debug`, like the SQL.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Timeout(_) => "timeout",
            Self::Sqlite(_) => "sqlite",
            Self::Duckdb(_) => "duckdb",
            Self::Server(_) => "server",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Database errors carry the server's own message, which is what people need to fix the query.
fn server_message(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(db) => db.message().to_owned(),
        other => other.to_string(),
    }
}

/// How a run was stopped, shared with the engine-side hooks that do the stopping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Cancelled,
    Timeout,
}

/// Runs `query` and collects at most `query.max_rows()` rows.
///
/// # Errors
///
/// Fails when the engine reports an error, the token is cancelled or the timeout expires.
pub async fn run(
    db: &Database,
    query: &GuardedQuery,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    let started = Instant::now();
    let mut result = match db.engine() {
        Engine::Sqlite(pool) => sqlite::run(pool, query, timeout, cancel).await?,
        Engine::Duckdb(handle) => duckdb::run(handle, query, timeout, cancel).await?,
        Engine::Postgres(pool) => server::run_postgres(pool, query, timeout, cancel).await?,
        Engine::Mysql(pool) => server::run_mysql(pool, query, timeout, cancel).await?,
    };
    result.elapsed_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    Ok(result)
}

/// Collects rows up to the limit, plus one to learn whether there were more.
struct Collector {
    limit: usize,
    rows: Vec<Vec<Cell>>,
    kinds: Vec<Option<CellKind>>,
    truncated: bool,
}

impl Collector {
    fn new(max_rows: u32) -> Self {
        let limit = usize::try_from(max_rows).unwrap_or(usize::MAX);
        Self {
            limit,
            // Capped so a large configured limit does not reserve memory up front.
            rows: Vec::with_capacity(limit.min(1024)),
            kinds: Vec::new(),
            truncated: false,
        }
    }

    /// Returns false once the limit is passed, telling the caller to stop reading.
    fn push(&mut self, row: Vec<(Cell, CellKind)>) -> bool {
        if self.rows.len() == self.limit {
            self.truncated = true;
            return false;
        }
        if self.kinds.len() < row.len() {
            self.kinds.resize(row.len(), None);
        }
        let mut cells = Vec::with_capacity(row.len());
        for (i, (cell, kind)) in row.into_iter().enumerate() {
            // A column's kind is the first non-null value's: SQLite types values, not columns.
            if cell != Cell::Null && self.kinds[i].is_none() {
                self.kinds[i] = Some(kind);
            }
            cells.push(cell);
        }
        self.rows.push(cells);
        true
    }

    fn finish(self, names: Vec<String>) -> QueryResult {
        let columns = names
            .into_iter()
            .enumerate()
            .map(|(i, name)| ResultColumn {
                name,
                kind: self
                    .kinds
                    .get(i)
                    .copied()
                    .flatten()
                    .unwrap_or(CellKind::Unknown),
            })
            .collect();
        QueryResult {
            columns,
            rows: self.rows,
            truncated: self.truncated,
            elapsed_ms: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::connect::Database;
    use crate::dialect::Dialect;
    use crate::guard::{GuardContext, guard};
    use crate::test_support::{duckdb_fixture, sqlite_fixture};

    const DATA: &str = "
        CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, price DECIMAL(10, 2), big BIGINT, raw BLOB);
        INSERT INTO t VALUES
            (1, 'uno', 1.50, 9007199254740993, NULL),
            (2, NULL, 2.25, 3, NULL),
            (3, 'tre', 3.00, -4, NULL);
    ";

    fn guarded(sql: &str, dialect: Dialect, max_rows: u32) -> GuardedQuery {
        guard(sql, &GuardContext { dialect, max_rows }).unwrap()
    }

    async fn both() -> (tempfile::TempDir, Database, Database) {
        let dir = tempfile::tempdir().unwrap();
        let sqlite = sqlite_fixture(dir.path(), DATA).await;
        let duck = duckdb_fixture(dir.path(), DATA);
        let a = Database::open_file(&sqlite).await.unwrap();
        let b = Database::open_file(&duck).await.unwrap();
        (dir, a, b)
    }

    #[tokio::test]
    async fn rows_and_types_come_back() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let q = guarded(
                "SELECT id, name, big FROM t ORDER BY id",
                db.kind().dialect(),
                100,
            );
            let r = run(db, &q, Duration::from_secs(5), &CancellationToken::new())
                .await
                .unwrap();
            let names: Vec<_> = r.columns.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["id", "name", "big"]);
            assert_eq!(r.rows.len(), 3);
            assert_eq!(r.rows[0][0], Cell::Number(1.0));
            assert_eq!(r.rows[1][1], Cell::Null);
            // Beyond 2^53 a JavaScript number would silently change the value.
            assert_eq!(r.rows[0][2], Cell::Text("9007199254740993".into()));
            assert_eq!(r.columns[0].kind, CellKind::Integer);
            assert!(!r.truncated);
        }
    }

    #[tokio::test]
    async fn results_stop_at_the_limit() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let q = guarded("SELECT * FROM t", db.kind().dialect(), 2);
            let r = run(db, &q, Duration::from_secs(5), &CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(r.rows.len(), 2);
            assert!(r.truncated);
        }
    }

    #[tokio::test]
    async fn empty_results_still_have_columns() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let q = guarded(
                "SELECT id, name FROM t WHERE id < 0",
                db.kind().dialect(),
                10,
            );
            let r = run(db, &q, Duration::from_secs(5), &CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(r.columns.len(), 2);
            assert_eq!(r.rows.len(), 0);
        }
    }

    /// A recursive CTE that would run for minutes.
    const ENDLESS: &str = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
                           SELECT count(*) FROM n";

    #[tokio::test]
    async fn long_queries_time_out() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let q = guarded(ENDLESS, db.kind().dialect(), 10);
            let r = run(
                db,
                &q,
                Duration::from_millis(300),
                &CancellationToken::new(),
            )
            .await;
            assert!(matches!(r, Err(ExecError::Timeout(_))), "{r:?}");
        }
    }

    #[tokio::test]
    async fn cancelling_stops_a_running_query() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let q = guarded(ENDLESS, db.kind().dialect(), 10);
            let token = CancellationToken::new();
            let trigger = token.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                trigger.cancel();
            });
            let r = run(db, &q, Duration::from_secs(30), &token).await;
            assert!(matches!(r, Err(ExecError::Cancelled)), "{r:?}");
        }
    }

    #[tokio::test]
    async fn the_connection_still_works_after_a_stop() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let dialect = db.kind().dialect();
            let endless = guarded(ENDLESS, dialect, 10);
            let _ = run(
                db,
                &endless,
                Duration::from_millis(100),
                &CancellationToken::new(),
            )
            .await;
            let q = guarded("SELECT 1 AS one", dialect, 10);
            let r = run(db, &q, Duration::from_secs(5), &CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(r.rows[0][0], Cell::Number(1.0));
        }
    }

    #[tokio::test]
    async fn engine_errors_are_reported() {
        let (_dir, sqlite, duck) = both().await;
        for db in [&sqlite, &duck] {
            let q = guarded("SELECT missing FROM t", db.kind().dialect(), 10);
            let r = run(db, &q, Duration::from_secs(5), &CancellationToken::new()).await;
            assert!(matches!(
                r,
                Err(ExecError::Sqlite(_) | ExecError::Duckdb(_))
            ));
        }
    }
}
