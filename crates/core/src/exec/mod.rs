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

/// Longest wait for a plan: planning is fast, a slow one means a busy server.
const PLAN_TIMEOUT: Duration = Duration::from_secs(5);

/// The planner's estimate of what `query` costs, in the server's own units, without running it:
/// `EXPLAIN`, not `EXPLAIN ANALYZE`, inside a read-only transaction. `None` for SQLite and
/// DuckDB, which have no comparable estimate, and when the plan cannot be read.
///
/// # Errors
///
/// Fails when the server refuses the plan, as it would refuse the query.
pub async fn estimated_cost(db: &Database, query: &GuardedQuery) -> Result<Option<f64>, ExecError> {
    if query
        .sql()
        .trim_start()
        .to_lowercase()
        .starts_with("explain")
    {
        return Ok(None);
    }
    let plan = async {
        match db.engine() {
            Engine::Sqlite(_) | Engine::Duckdb(_) => Ok(None),
            Engine::Postgres(pool) => {
                let mut tx = pool
                    .begin_with("BEGIN TRANSACTION READ ONLY")
                    .await
                    .map_err(ExecError::Server)?;
                let lines: Vec<String> =
                    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {}", query.sql())))
                        .fetch_all(&mut *tx)
                        .await
                        .map_err(ExecError::Server)?;
                let _ = tx.rollback().await;
                Ok(lines.first().and_then(|line| postgres_cost(line)))
            }
            Engine::Mysql(pool) => {
                let mut tx = pool
                    .begin_with("START TRANSACTION READ ONLY")
                    .await
                    .map_err(ExecError::Server)?;
                let plan: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "EXPLAIN FORMAT=JSON {}",
                    query.sql()
                )))
                .fetch_optional(&mut *tx)
                .await
                .map_err(ExecError::Server)?;
                let _ = tx.rollback().await;
                Ok(plan.as_deref().and_then(mysql_cost))
            }
        }
    };
    tokio::time::timeout(PLAN_TIMEOUT, plan)
        .await
        .unwrap_or(Ok(None))
}

/// The total cost from the first line of a Postgres text plan:
/// `Seq Scan on t  (cost=0.00..35.50 rows=2550 width=4)` gives 35.5.
#[must_use]
pub fn postgres_cost(line: &str) -> Option<f64> {
    let after = &line[line.find("cost=")? + "cost=".len()..];
    let total = after.split_once("..")?.1;
    let number: String = total
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    number.parse().ok()
}

/// `query_block.cost_info.query_cost` from a MySQL JSON plan, which writes it as a string.
#[must_use]
pub fn mysql_cost(plan: &str) -> Option<f64> {
    let plan: serde_json::Value = serde_json::from_str(plan).ok()?;
    let cost = &plan["query_block"]["cost_info"]["query_cost"];
    cost.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| cost.as_f64())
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

#[cfg(test)]
mod cost_tests {
    use super::*;

    #[test]
    fn plans_give_their_cost() {
        assert_eq!(
            postgres_cost("Seq Scan on orders  (cost=0.00..1234.56 rows=50000 width=40)"),
            Some(1234.56)
        );
        assert_eq!(
            postgres_cost("Hash Join  (cost=270.00..98765.25 rows=10 width=8)"),
            Some(98765.25)
        );
        assert_eq!(postgres_cost("Result"), None);
        assert_eq!(
            mysql_cost(r#"{"query_block": {"cost_info": {"query_cost": "2500.75"}}}"#),
            Some(2500.75)
        );
        assert_eq!(mysql_cost(r#"{"query_block": {}}"#), None);
        assert_eq!(mysql_cost("not json"), None);
    }

    #[tokio::test]
    async fn files_have_no_estimate() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            crate::test_support::sqlite_fixture(dir.path(), "CREATE TABLE t (a INTEGER);").await;
        let db = Database::open_file(&path).await.unwrap();
        let query = crate::guard::guard(
            "SELECT * FROM t",
            &crate::guard::GuardContext {
                dialect: db.kind().dialect(),
                max_rows: 10,
            },
        )
        .unwrap();
        assert_eq!(estimated_cost(&db, &query).await.unwrap(), None);
    }
}
