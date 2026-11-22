//! Fixture databases for unit tests, built in a temporary folder with a writable connection that
//! is closed before the code under test opens the file read-only.

use std::path::{Path, PathBuf};

use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};

pub async fn sqlite_fixture(dir: &Path, sql: &str) -> PathBuf {
    let path = dir.join("fixture.sqlite");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    path
}

pub fn duckdb_fixture(dir: &Path, sql: &str) -> PathBuf {
    let path = dir.join("fixture.duckdb");
    let conn = duckdb::Connection::open(&path).unwrap();
    conn.execute_batch(sql).unwrap();
    drop(conn);
    path
}

/// A small shop schema shared by introspection and analysis tests.
pub const SHOP_SQL: &str = "
    CREATE TABLE customers (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        email TEXT
    );
    CREATE TABLE orders (
        id INTEGER PRIMARY KEY,
        customer_id INTEGER NOT NULL REFERENCES customers (id),
        status INTEGER NOT NULL,
        ordered_at DATE
    );
    CREATE TABLE order_lines (
        order_id INTEGER NOT NULL REFERENCES orders (id),
        line_no INTEGER NOT NULL,
        quantity INTEGER NOT NULL,
        PRIMARY KEY (order_id, line_no)
    );
    CREATE INDEX orders_by_customer ON orders (customer_id);
    CREATE VIEW big_orders AS SELECT * FROM orders WHERE status = 1;
";
