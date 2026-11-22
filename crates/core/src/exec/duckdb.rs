use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use duckdb::Connection;
use duckdb::types::{Value, ValueRef};
use tokio_util::sync::CancellationToken;

use super::value::{
    blob, date_from_days, integer, real, time_from_micros, timestamp_from_micros, unsigned,
    wide_integer,
};
use super::{Cell, CellKind, Collector, ExecError, QueryResult, Stop};
use crate::connect::DuckdbHandle;
use crate::guard::GuardedQuery;

pub(super) async fn run(
    handle: &DuckdbHandle,
    query: &GuardedQuery,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    let stop: Arc<Mutex<Option<Stop>>> = Arc::default();
    let finished = CancellationToken::new();

    // DuckDB runs on a blocking thread; this task interrupts it from outside when the user
    // cancels or the deadline passes.
    let watchdog = {
        let interrupt = Arc::clone(&handle.interrupt);
        let stop = Arc::clone(&stop);
        let cancel = cancel.clone();
        let finished = finished.clone();
        tokio::spawn(async move {
            let reason = tokio::select! {
                () = finished.cancelled() => return,
                () = cancel.cancelled() => Stop::Cancelled,
                () = tokio::time::sleep(timeout) => Stop::Timeout,
            };
            if let Ok(mut slot) = stop.lock() {
                *slot = Some(reason);
            }
            interrupt.interrupt();
        })
    };

    let conn = Arc::clone(&handle.conn);
    let sql = query.sql().to_owned();
    let max_rows = query.max_rows();
    let outcome = tokio::task::spawn_blocking(move || collect(&conn, &sql, max_rows)).await;
    finished.cancel();
    let _ = watchdog.await;

    let stopped = stop.lock().ok().and_then(|slot| *slot);
    match (outcome, stopped) {
        (Ok(Ok(result)), _) => Ok(result),
        (_, Some(Stop::Cancelled)) => Err(ExecError::Cancelled),
        (_, Some(Stop::Timeout)) => Err(ExecError::Timeout(timeout)),
        (Ok(Err(error)), None) => Err(error),
        (Err(_), None) => Err(ExecError::Interrupted),
    }
}

fn collect(conn: &Mutex<Connection>, sql: &str, max_rows: u32) -> Result<QueryResult, ExecError> {
    let conn = conn.lock().map_err(|_| ExecError::Interrupted)?;
    let mut statement = conn.prepare(sql).map_err(ExecError::Duckdb)?;
    let mut rows = statement.query([]).map_err(ExecError::Duckdb)?;
    let names = rows
        .as_ref()
        .map_or_else(Vec::new, duckdb::Statement::column_names);

    let mut collector = Collector::new(max_rows);
    while let Some(row) = rows.next().map_err(ExecError::Duckdb)? {
        let mut cells = Vec::with_capacity(names.len());
        for i in 0..names.len() {
            cells.push(cell(row.get_ref(i).map_err(ExecError::Duckdb)?));
        }
        if !collector.push(cells) {
            break;
        }
    }
    Ok(collector.finish(names))
}

fn cell(value: ValueRef<'_>) -> (Cell, CellKind) {
    match value {
        ValueRef::Null => (Cell::Null, CellKind::Unknown),
        ValueRef::Boolean(b) => (Cell::Bool(b), CellKind::Boolean),
        ValueRef::TinyInt(v) => (integer(v.into()), CellKind::Integer),
        ValueRef::SmallInt(v) => (integer(v.into()), CellKind::Integer),
        ValueRef::Int(v) => (integer(v.into()), CellKind::Integer),
        ValueRef::BigInt(v) => (integer(v), CellKind::Integer),
        ValueRef::HugeInt(v) => (wide_integer(v), CellKind::Integer),
        ValueRef::UHugeInt(v) => (
            i128::try_from(v).map_or_else(|_| Cell::Text(v.to_string()), wide_integer),
            CellKind::Integer,
        ),
        ValueRef::UTinyInt(v) => (integer(v.into()), CellKind::Integer),
        ValueRef::USmallInt(v) => (integer(v.into()), CellKind::Integer),
        ValueRef::UInt(v) => (integer(v.into()), CellKind::Integer),
        ValueRef::UBigInt(v) => (unsigned(v), CellKind::Integer),
        ValueRef::Float(v) => (real(v.into()), CellKind::Real),
        ValueRef::Double(v) => (real(v), CellKind::Real),
        // Exact decimals as text: a double would turn 0.10 into 0.1000000000000000055...
        ValueRef::Decimal(d) => (Cell::Text(d.to_string()), CellKind::Decimal),
        ValueRef::Timestamp(unit, v) => (
            Cell::Text(timestamp_from_micros(unit.to_micros(v))),
            CellKind::Timestamp,
        ),
        ValueRef::Date32(days) => (Cell::Text(date_from_days(days.into())), CellKind::Date),
        ValueRef::Time64(unit, v) => (
            Cell::Text(time_from_micros(unit.to_micros(v))),
            CellKind::Time,
        ),
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => (
            Cell::Text(format!(
                "{months} months {days} days {}",
                time_from_micros(nanos / 1000)
            )),
            CellKind::Interval,
        ),
        ValueRef::Text(bytes) => (
            Cell::Text(String::from_utf8_lossy(bytes).into_owned()),
            CellKind::Text,
        ),
        ValueRef::Blob(bytes) | ValueRef::Geometry(bytes) => (blob(bytes), CellKind::Blob),
        nested => (
            Cell::Text(nested_text(&nested.to_owned())),
            CellKind::Nested,
        ),
    }
}

/// Lists, structs and maps as compact text, close to how DuckDB prints them.
fn nested_text(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("NULL"),
        Value::Text(s) | Value::Enum(s) => {
            let _ = write!(out, "'{s}'");
        }
        Value::List(items) | Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Struct(fields) => {
            out.push('{');
            for (i, (name, item)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "'{name}': ");
                write_value(out, item);
            }
            out.push('}');
        }
        Value::Map(entries) => {
            out.push('{');
            for (i, (key, item)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, key);
                out.push('=');
                write_value(out, item);
            }
            out.push('}');
        }
        Value::Union(inner) => write_value(out, inner),
        scalar => match cell(ValueRef::from(scalar)).0 {
            Cell::Null => out.push_str("NULL"),
            Cell::Bool(b) => {
                let _ = write!(out, "{b}");
            }
            Cell::Number(n) => {
                let _ = write!(out, "{n}");
            }
            Cell::Text(t) => out.push_str(&t),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use crate::connect::FileDatabase;
    use crate::dialect::Dialect;
    use crate::exec::{Cell, CellKind, run};
    use crate::guard::{GuardContext, guard};
    use crate::test_support::duckdb_fixture;

    #[tokio::test]
    async fn engine_specific_types_are_readable() {
        let dir = tempfile::tempdir().unwrap();
        let path = duckdb_fixture(dir.path(), "CREATE TABLE t (a INT);");
        let db = FileDatabase::open(&path).await.unwrap();
        let q = guard(
            "SELECT DATE '2024-02-29' AS d, TIMESTAMP '2024-02-29 12:00:00' AS ts, \
             CAST(0.10 AS DECIMAL(5, 2)) AS money, [1, 2] AS list, \
             {'a': 1} AS rec, 170141183460469231731687303715884105727::HUGEINT AS huge",
            &GuardContext {
                dialect: Dialect::Duckdb,
                max_rows: 10,
            },
        )
        .unwrap();
        let r = run(&db, &q, Duration::from_secs(5), &CancellationToken::new())
            .await
            .unwrap();
        let row = &r.rows[0];
        assert_eq!(row[0], Cell::Text("2024-02-29".into()));
        assert_eq!(row[1], Cell::Text("2024-02-29 12:00:00".into()));
        assert_eq!(row[2], Cell::Text("0.10".into()));
        assert_eq!(row[3], Cell::Text("[1, 2]".into()));
        assert_eq!(row[4], Cell::Text("{'a': 1}".into()));
        assert_eq!(
            row[5],
            Cell::Text("170141183460469231731687303715884105727".into())
        );
        assert_eq!(r.columns[2].kind, CellKind::Decimal);
        assert_eq!(r.columns[3].kind, CellKind::Nested);
    }
}
