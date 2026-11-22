use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use sqlx::sqlite::{SqliteConnection, SqlitePool, SqliteRow};
use sqlx::{AssertSqlSafe, Column, Executor, Row, SqlSafeStr, TypeInfo, ValueRef};
use tokio_util::sync::CancellationToken;

use super::value::{blob, integer, real};
use super::{Cell, CellKind, Collector, ExecError, QueryResult, Stop};
use crate::guard::GuardedQuery;

/// VM instructions between two checks of the cancel flag and the deadline: frequent enough to
/// stop within milliseconds, rare enough to cost nothing measurable.
const PROGRESS_OPS: i32 = 1_000;
/// Client-side backstop over the engine-side deadline, for time spent outside the VM.
const CLIENT_GRACE: Duration = Duration::from_secs(2);

pub(super) async fn run(
    pool: &SqlitePool,
    query: &GuardedQuery,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    let mut conn = pool.acquire().await.map_err(ExecError::Sqlite)?;
    let stop: Arc<Mutex<Option<Stop>>> = Arc::default();
    let deadline = Instant::now() + timeout;
    {
        let stop = Arc::clone(&stop);
        let cancel = cancel.clone();
        // SQLite has no statement timeout; the progress handler is how a long query is stopped
        // from inside the engine, without unsafe code calling sqlite3_interrupt.
        conn.lock_handle()
            .await
            .map_err(ExecError::Sqlite)?
            .set_progress_handler(PROGRESS_OPS, move || {
                let reason = if cancel.is_cancelled() {
                    Some(Stop::Cancelled)
                } else if Instant::now() >= deadline {
                    Some(Stop::Timeout)
                } else {
                    None
                };
                if let (Some(reason), Ok(mut slot)) = (reason, stop.lock()) {
                    *slot = Some(reason);
                    return false;
                }
                true
            });
    }

    let outcome = tokio::time::timeout(timeout + CLIENT_GRACE, collect(&mut conn, query)).await;

    // The connection goes back to the pool: it must not keep a handler holding this deadline.
    if let Ok(mut handle) = conn.lock_handle().await {
        handle.remove_progress_handler();
    }

    let stopped = stop.lock().ok().and_then(|slot| *slot);
    match (outcome, stopped) {
        (Ok(Ok(result)), _) => Ok(result),
        (_, Some(Stop::Cancelled)) => Err(ExecError::Cancelled),
        (Err(_), _) | (_, Some(Stop::Timeout)) => Err(ExecError::Timeout(timeout)),
        (Ok(Err(error)), None) => Err(error),
    }
}

async fn collect(
    conn: &mut SqliteConnection,
    query: &GuardedQuery,
) -> Result<QueryResult, ExecError> {
    // Describing first gives column names even when no row comes back.
    let names: Vec<String> = (&mut *conn)
        .describe(AssertSqlSafe(query.sql().to_owned()).into_sql_str())
        .await
        .map_err(ExecError::Sqlite)?
        .columns()
        .iter()
        .map(|c| c.name().to_owned())
        .collect();

    let mut collector = Collector::new(query.max_rows());
    let mut rows = sqlx::query(AssertSqlSafe(query.sql().to_owned())).fetch(&mut *conn);
    while let Some(row) = rows.try_next().await.map_err(ExecError::Sqlite)? {
        let cells = (0..row.len()).map(|i| cell(&row, i)).collect();
        if !collector.push(cells) {
            break;
        }
    }
    Ok(collector.finish(names))
}

/// SQLite types each value, not each column, so the storage class of this value decides how it
/// is read.
fn cell(row: &SqliteRow, index: usize) -> (Cell, CellKind) {
    let Ok(raw) = row.try_get_raw(index) else {
        return (Cell::Null, CellKind::Unknown);
    };
    if raw.is_null() {
        return (Cell::Null, CellKind::Unknown);
    }
    let storage = raw.type_info().name().to_owned();
    match storage.as_str() {
        "INTEGER" => row
            .try_get_unchecked::<i64, _>(index)
            .map_or((Cell::Null, CellKind::Unknown), |v| {
                (integer(v), CellKind::Integer)
            }),
        "REAL" => row
            .try_get_unchecked::<f64, _>(index)
            .map_or((Cell::Null, CellKind::Unknown), |v| {
                (real(v), CellKind::Real)
            }),
        "BLOB" => row
            .try_get_unchecked::<Vec<u8>, _>(index)
            .map_or((Cell::Null, CellKind::Unknown), |v| {
                (blob(&v), CellKind::Blob)
            }),
        _ => row
            .try_get_unchecked::<String, _>(index)
            .map_or((Cell::Null, CellKind::Unknown), |v| {
                (Cell::Text(v), CellKind::Text)
            }),
    }
}
