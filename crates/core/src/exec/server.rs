//! Running queries on Postgres and MySQL.
//!
//! Queries go through the text protocol (`raw_sql`): every value arrives as the server prints it,
//! so decimals, dates and 64-bit integers stay exact, and the type name decides how the cell is
//! presented. Each query runs inside its own `READ ONLY` transaction, on top of the session's
//! read-only default.
//!
//! Cancelling sends `pg_cancel_backend` or `KILL QUERY` from a second pooled connection, the
//! documented way to stop a statement on these servers.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::TryStreamExt;
use sqlx::mysql::{MySql, MySqlPool, MySqlRow};
use sqlx::postgres::{PgPool, PgRow, Postgres};
use sqlx::{AssertSqlSafe, Column, Connection, Executor, Row, SqlSafeStr, TypeInfo, ValueRef};
use tokio_util::sync::CancellationToken;

use super::value::{integer, real};
use super::{Cell, CellKind, Collector, ExecError, QueryResult, Stop};
use crate::guard::GuardedQuery;

pub(super) async fn run_postgres(
    pool: &PgPool,
    query: &GuardedQuery,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    let mut conn = pool.acquire().await.map_err(ExecError::Server)?;
    // Inside the transaction on purpose: behind a pooler (PgBouncer, Neon, Supabase) only the
    // transaction is tied to one server connection, so the backend to cancel and the timeout
    // are read and set there. Directly connected, it is the same connection either way.
    let mut tx = conn
        .begin_with("BEGIN TRANSACTION READ ONLY")
        .await
        .map_err(ExecError::Server)?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .map_err(ExecError::Server)?;
    // A number computed here, not user input: safe to format into SQL.
    let server_ms = (timeout + Duration::from_secs(2)).as_millis();
    sqlx::query(AssertSqlSafe(format!(
        "SET LOCAL statement_timeout = {server_ms}"
    )))
    .execute(&mut *tx)
    .await
    .map_err(ExecError::Server)?;

    let stop: Arc<Mutex<Option<Stop>>> = Arc::default();
    let finished = CancellationToken::new();
    let watchdog = {
        let pool = pool.clone();
        let (stop, cancel, finished) = (Arc::clone(&stop), cancel.clone(), finished.clone());
        tokio::spawn(async move {
            let Some(reason) = wait_for_stop(&finished, &cancel, timeout).await else {
                return;
            };
            record(&stop, reason);
            // Cancelling one's own backend needs no privilege.
            let _ = sqlx::query("SELECT pg_cancel_backend($1)")
                .bind(pid)
                .execute(&pool)
                .await;
        })
    };

    let outcome = async {
        let result = collect::<Postgres>(&mut tx, query, postgres_cell).await;
        // Read-only: nothing to keep, and rolling back also clears an aborted transaction.
        let _ = tx.rollback().await;
        result
    }
    .await;

    finished.cancel();
    let _ = watchdog.await;
    resolve(outcome, &stop, timeout)
}

pub(super) async fn run_mysql(
    pool: &MySqlPool,
    query: &GuardedQuery,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    let mut conn = pool.acquire().await.map_err(ExecError::Server)?;
    let id: u64 = sqlx::query_scalar("SELECT CONNECTION_ID()")
        .fetch_one(&mut *conn)
        .await
        .map_err(ExecError::Server)?;

    let stop: Arc<Mutex<Option<Stop>>> = Arc::default();
    let finished = CancellationToken::new();
    let watchdog = {
        let pool = pool.clone();
        let (stop, cancel, finished) = (Arc::clone(&stop), cancel.clone(), finished.clone());
        tokio::spawn(async move {
            let Some(reason) = wait_for_stop(&finished, &cancel, timeout).await else {
                return;
            };
            record(&stop, reason);
            // KILL takes no bind parameters; the id is a number the server gave us.
            let _ = sqlx::query(AssertSqlSafe(format!("KILL QUERY {id}")))
                .execute(&pool)
                .await;
        })
    };

    let outcome = async {
        let mut tx = conn
            .begin_with("START TRANSACTION READ ONLY")
            .await
            .map_err(ExecError::Server)?;
        let result = collect::<MySql>(&mut tx, query, mysql_cell).await;
        let _ = tx.rollback().await;
        result
    }
    .await;

    finished.cancel();
    let _ = watchdog.await;
    resolve(outcome, &stop, timeout)
}

async fn wait_for_stop(
    finished: &CancellationToken,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Option<Stop> {
    tokio::select! {
        () = finished.cancelled() => None,
        () = cancel.cancelled() => Some(Stop::Cancelled),
        () = tokio::time::sleep(timeout) => Some(Stop::Timeout),
    }
}

fn record(stop: &Mutex<Option<Stop>>, reason: Stop) {
    if let Ok(mut slot) = stop.lock() {
        *slot = Some(reason);
    }
}

fn resolve(
    outcome: Result<QueryResult, ExecError>,
    stop: &Mutex<Option<Stop>>,
    timeout: Duration,
) -> Result<QueryResult, ExecError> {
    let stopped = stop.lock().ok().and_then(|slot| *slot);
    match (outcome, stopped) {
        (Ok(result), _) => Ok(result),
        (Err(_), Some(Stop::Cancelled)) => Err(ExecError::Cancelled),
        (Err(_), Some(Stop::Timeout)) => Err(ExecError::Timeout(timeout)),
        (Err(error), None) => Err(error),
    }
}

async fn collect<DB>(
    conn: &mut DB::Connection,
    query: &GuardedQuery,
    to_cell: fn(&DB::Row, usize) -> (Cell, CellKind),
) -> Result<QueryResult, ExecError>
where
    DB: sqlx::Database,
    for<'c> &'c mut DB::Connection: Executor<'c, Database = DB>,
{
    // Column names come from the prepared statement, so an empty result still has a header.
    let names: Vec<String> = (&mut *conn)
        .describe(AssertSqlSafe(query.sql().to_owned()).into_sql_str())
        .await
        .map_err(ExecError::Server)?
        .columns()
        .iter()
        .map(|c| c.name().to_owned())
        .collect();

    let mut collector = Collector::new(query.max_rows());
    let mut rows = sqlx::raw_sql(AssertSqlSafe(query.sql().to_owned())).fetch(&mut *conn);
    while let Some(row) = rows.try_next().await.map_err(ExecError::Server)? {
        let cells = (0..row.len()).map(|i| to_cell(&row, i)).collect();
        if !collector.push(cells) {
            break;
        }
    }
    Ok(collector.finish(names))
}

fn postgres_cell(row: &PgRow, index: usize) -> (Cell, CellKind) {
    let Ok(raw) = row.try_get_raw(index) else {
        return (Cell::Null, CellKind::Unknown);
    };
    if raw.is_null() {
        return (Cell::Null, CellKind::Unknown);
    }
    let type_name = raw.type_info().name().to_owned();
    let Ok(text) = row.try_get_unchecked::<String, _>(index) else {
        return (Cell::Null, CellKind::Unknown);
    };
    classify(&type_name, text)
}

fn mysql_cell(row: &MySqlRow, index: usize) -> (Cell, CellKind) {
    let Ok(raw) = row.try_get_raw(index) else {
        return (Cell::Null, CellKind::Unknown);
    };
    if raw.is_null() {
        return (Cell::Null, CellKind::Unknown);
    }
    let type_name = raw.type_info().name().to_owned();
    match row.try_get_unchecked::<String, _>(index) {
        Ok(text) => classify(&type_name, text),
        // Binary data that is not valid UTF-8.
        Err(_) => row
            .try_get_unchecked::<Vec<u8>, _>(index)
            .map_or((Cell::Null, CellKind::Unknown), |bytes| {
                (super::value::blob(&bytes), CellKind::Blob)
            }),
    }
}

/// Turns the server's text for a value into a cell, by the column's type name.
fn classify(type_name: &str, text: String) -> (Cell, CellKind) {
    let upper = type_name.to_uppercase();
    let name = upper.as_str();
    if matches!(
        name,
        "INT2"
            | "INT4"
            | "INT8"
            | "OID"
            | "TINYINT"
            | "SMALLINT"
            | "MEDIUMINT"
            | "INT"
            | "BIGINT"
            | "YEAR"
    ) || name.ends_with(" UNSIGNED")
    {
        return text.parse::<i64>().map_or_else(
            // Unsigned 64-bit values beyond i64 stay exact as text.
            |_| (Cell::Text(text.clone()), CellKind::Integer),
            |v| (integer(v), CellKind::Integer),
        );
    }
    match name {
        "FLOAT4" | "FLOAT8" | "FLOAT" | "DOUBLE" | "REAL" => text
            .parse::<f64>()
            .map_or((Cell::Text(text.clone()), CellKind::Real), |v| {
                (real(v), CellKind::Real)
            }),
        "NUMERIC" | "DECIMAL" | "MONEY" => (Cell::Text(text), CellKind::Decimal),
        // Postgres prints booleans as t/f; MySQL has no boolean type (TINYINT(1) is an integer).
        "BOOL" | "BOOLEAN" => (Cell::Bool(text == "t" || text == "true"), CellKind::Boolean),
        "DATE" => (Cell::Text(text), CellKind::Date),
        "TIME" | "TIMETZ" => (Cell::Text(text), CellKind::Time),
        "TIMESTAMP" | "TIMESTAMPTZ" | "DATETIME" => (Cell::Text(text), CellKind::Timestamp),
        "INTERVAL" => (Cell::Text(text), CellKind::Interval),
        "BYTEA" | "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "BINARY" | "VARBINARY" => {
            (Cell::Text(text), CellKind::Blob)
        }
        "JSON" | "JSONB" => (Cell::Text(text), CellKind::Nested),
        _ if name.ends_with("[]") => (Cell::Text(text), CellKind::Nested),
        _ => (Cell::Text(text), CellKind::Text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_values_become_typed_cells() {
        assert_eq!(
            classify("INT4", "42".into()),
            (Cell::Number(42.0), CellKind::Integer)
        );
        assert_eq!(
            classify("INT8", "9007199254740993".into()).0,
            Cell::Text("9007199254740993".into())
        );
        assert_eq!(
            classify("BIGINT UNSIGNED", "18446744073709551615".into()).0,
            Cell::Text("18446744073709551615".into())
        );
        assert_eq!(
            classify("NUMERIC", "0.10".into()),
            (Cell::Text("0.10".into()), CellKind::Decimal)
        );
        assert_eq!(classify("BOOL", "t".into()).0, Cell::Bool(true));
        assert_eq!(classify("FLOAT8", "1.5".into()).0, Cell::Number(1.5));
        assert_eq!(
            classify("TIMESTAMPTZ", "2024-02-29 12:00:00+01".into()).1,
            CellKind::Timestamp
        );
        assert_eq!(classify("_INT4[]", "{1,2}".into()).1, CellKind::Nested);
        assert_eq!(
            classify("VARCHAR", "x".into()),
            (Cell::Text("x".into()), CellKind::Text)
        );
    }
}
