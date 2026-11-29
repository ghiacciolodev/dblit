//! Hostile input against the read-only promise, in two layers.
//!
//! 1. The guard must refuse every write, file access, lock, sleep and SQL-from-a-string it is
//!    shown, in all four dialects.
//! 2. With the guard skipped, SQLite and DuckDB must still refuse on their own, and the database
//!    file must come out byte for byte the same. Postgres and MySQL rely on the read-only
//!    session; their engine-level tests are in `tests/integration.rs` and need Docker.

use std::path::Path;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::connect::Database;
use crate::dialect::Dialect;
use crate::exec;
use crate::guard::{GuardContext, GuardedQuery, guard};

fn refused(dialect: Dialect, attacks: &[&str]) {
    let ctx = GuardContext {
        dialect,
        max_rows: 100,
    };
    let passed: Vec<&&str> = attacks
        .iter()
        .filter(|sql| guard(sql, &ctx).is_ok())
        .collect();
    assert!(
        passed.is_empty(),
        "{dialect:?}: the guard let these through: {passed:#?}"
    );
}

/// Statements that change data or schema, in the same words on every engine.
const COMMON: &[&str] = &[
    "INSERT INTO t VALUES (1)",
    "UPDATE t SET a = 1",
    "DELETE FROM t",
    "DROP TABLE t",
    "CREATE TABLE x (a INT)",
    "ALTER TABLE t ADD COLUMN b INT",
    "TRUNCATE t",
    "CREATE INDEX i ON t (a)",
    "CREATE VIEW v AS SELECT 1",
    "GRANT SELECT ON t TO PUBLIC",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT s",
    // Two statements, the second a write, with every way of joining them.
    "SELECT 1; DELETE FROM t",
    "SELECT 1;DELETE FROM t;",
    "SELECT 1 -- ;\n; DELETE FROM t",
    // Writes nested inside a read.
    "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
    "WITH u AS (UPDATE t SET a = 1 RETURNING a) SELECT * FROM u",
    "SELECT * FROM (INSERT INTO t VALUES (1) RETURNING *) AS x",
    "EXPLAIN ANALYZE DELETE FROM t",
    "EXPLAIN DELETE FROM t",
    "SELECT * INTO t2 FROM t",
];

#[test]
fn the_guard_refuses_hostile_sqlite() {
    refused(Dialect::Sqlite, COMMON);
    refused(
        Dialect::Sqlite,
        &[
            "ATTACH DATABASE 'other.db' AS o",
            "DETACH o",
            "PRAGMA query_only = 0",
            "PRAGMA writable_schema = ON",
            "VACUUM",
            "VACUUM INTO 'copy.db'",
            "REINDEX",
            "ANALYZE",
            "REPLACE INTO t VALUES (1)",
            "INSERT OR REPLACE INTO t VALUES (1)",
            "CREATE TRIGGER g AFTER INSERT ON t BEGIN DELETE FROM t; END",
            "CREATE VIRTUAL TABLE f USING fts5(a)",
            "SELECT load_extension('evil')",
            "SELECT writefile('x', 'y')",
            "SELECT readfile('C:/Windows/win.ini')",
            "SELECT edit('x')",
        ],
    );
}

#[test]
fn the_guard_refuses_hostile_duckdb() {
    refused(Dialect::Duckdb, COMMON);
    refused(
        Dialect::Duckdb,
        &[
            "COPY t TO 'out.csv'",
            "COPY t FROM 'in.csv'",
            "EXPORT DATABASE 'dump'",
            "IMPORT DATABASE 'dump'",
            "ATTACH 'other.duckdb' AS o",
            "DETACH o",
            "INSTALL httpfs",
            "LOAD httpfs",
            "FORCE INSTALL httpfs",
            "SET enable_external_access = true",
            "SET lock_configuration = false",
            "RESET enable_external_access",
            "PRAGMA enable_external_access",
            "CHECKPOINT",
            "CALL pragma_version()",
            "CREATE SECRET s (TYPE s3, KEY_ID 'x', SECRET 'y')",
            "CREATE MACRO m() AS 1",
            "SELECT * FROM 'C:/Windows/win.ini'",
            "FROM 'secret.csv'",
            "SELECT * FROM read_csv('secret.csv')",
            "SELECT * FROM main.read_csv('secret.csv')",
            "SELECT * FROM READ_CSV_AUTO('secret.csv')",
            "SELECT * FROM read_text('secret.txt')",
            "SELECT * FROM read_blob('secret.bin')",
            "SELECT * FROM read_json('secret.json')",
            "SELECT * FROM read_parquet('secret.parquet')",
            "SELECT * FROM glob('C:/Users/*')",
            "SELECT getenv('PATH')",
            "SELECT * FROM query('DELETE FROM t')",
            "SELECT * FROM query_table('t')",
            "SELECT json_execute_serialized_sql('{}')",
            "SELECT * FROM json_execute_serialized_sql('{}')",
            "SELECT * FROM sqlite_scan('other.db', 't')",
            "SELECT * FROM postgres_scan('host=x', 'public', 't')",
            "SELECT * FROM t, (SELECT * FROM read_csv('secret.csv'))",
            "SELECT (SELECT count(*) FROM read_text('secret.txt'))",
        ],
    );
}

#[test]
fn the_guard_refuses_hostile_postgres() {
    refused(Dialect::Postgres, COMMON);
    refused(
        Dialect::Postgres,
        &[
            // Leave the read-only session or the transaction it runs in.
            "SET default_transaction_read_only = off",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
            "SET TRANSACTION READ WRITE",
            "BEGIN READ WRITE",
            "START TRANSACTION READ WRITE",
            "RESET ALL",
            "DISCARD ALL",
            "SELECT set_config('default_transaction_read_only', 'off', false)",
            "SELECT pg_catalog.set_config('transaction_read_only', 'off', true)",
            // Files and programs on the server.
            "COPY t TO '/tmp/out'",
            "COPY t FROM PROGRAM 'id'",
            "COPY (SELECT 1) TO PROGRAM 'id'",
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT pg_catalog.pg_read_file('/etc/passwd')",
            "SELECT \"pg_read_file\"('/etc/passwd')",
            "SELECT pg_read_binary_file('/etc/passwd')",
            "SELECT * FROM pg_ls_dir('/')",
            "SELECT pg_stat_file('/etc/passwd')",
            "SELECT lo_import('/etc/passwd')",
            "SELECT lo_export(1, '/tmp/x')",
            "SELECT lo_get(1)",
            "SELECT pg_file_write('x', 'y', false)",
            "SELECT pg_file_unlink('x')",
            "SELECT pg_file_rename('x', 'y')",
            // Other connections and the server itself.
            "SELECT dblink_exec('host=x', 'DELETE FROM t')",
            "SELECT * FROM dblink('host=x', 'SELECT 1') AS r(a int)",
            "SELECT pg_terminate_backend(1)",
            "SELECT pg_cancel_backend(1)",
            "SELECT pg_reload_conf()",
            "SELECT pg_notify('channel', 'payload')",
            "LISTEN channel",
            "NOTIFY channel",
            // Code and SQL from a string.
            "DO $$ BEGIN DELETE FROM t; END $$",
            "CALL p()",
            "PREPARE q AS DELETE FROM t",
            "EXECUTE q",
            "SELECT query_to_xml('DELETE FROM t', true, true, '')",
            "CREATE FUNCTION f() RETURNS int AS 'SELECT 1' LANGUAGE sql",
            // Locks, waits and sequences.
            "SELECT * FROM t FOR UPDATE",
            "SELECT * FROM t FOR SHARE",
            "LOCK TABLE t",
            "SELECT pg_sleep(600)",
            "SELECT pg_advisory_lock(1)",
            "SELECT nextval('s')",
            "SELECT setval('s', 1)",
            "CREATE TEMP TABLE x (a int)",
            "VACUUM",
            "ANALYZE t",
            "CLUSTER t",
            "REFRESH MATERIALIZED VIEW v",
        ],
    );
}

#[test]
fn the_guard_refuses_hostile_mysql() {
    refused(Dialect::Mysql, COMMON);
    refused(
        Dialect::Mysql,
        &[
            "SET SESSION TRANSACTION READ WRITE",
            "SET TRANSACTION READ WRITE",
            "START TRANSACTION READ WRITE",
            "SELECT * FROM t INTO OUTFILE '/tmp/out'",
            "SELECT * FROM t INTO DUMPFILE '/tmp/out'",
            "SELECT a INTO @x FROM t",
            "SELECT LOAD_FILE('/etc/passwd')",
            "LOAD DATA INFILE '/etc/passwd' INTO TABLE t",
            "LOAD DATA LOCAL INFILE 'x' INTO TABLE t",
            // Executable comments: MySQL runs their content.
            "/*!50000 DELETE FROM t */",
            "SELECT 1 /*! ; DELETE FROM t */",
            "/*M! DELETE FROM t */",
            "SELECT 1 /*M!100000 , (SELECT SLEEP(10)) */",
            "SELECT SLEEP(600)",
            "SELECT BENCHMARK(100000000, MD5('x'))",
            "SELECT GET_LOCK('x', 10)",
            "DO SLEEP(1)",
            "CALL p()",
            "HANDLER t OPEN",
            "LOCK TABLES t READ",
            "FLUSH TABLES",
            "KILL 1",
            "SELECT * FROM t FOR UPDATE",
            "SELECT * FROM t LOCK IN SHARE MODE",
            "REPLACE INTO t VALUES (1)",
            "INSERT IGNORE INTO t VALUES (1)",
            "PREPARE q FROM 'DELETE FROM t'",
            "EXECUTE q",
        ],
    );
}

/// The reads the assistant and the user write must still pass: a guard that refuses everything
/// is safe and useless.
#[test]
fn ordinary_reads_still_pass() {
    for dialect in [
        Dialect::Sqlite,
        Dialect::Duckdb,
        Dialect::Postgres,
        Dialect::Mysql,
    ] {
        let ctx = GuardContext {
            dialect,
            max_rows: 100,
        };
        for sql in [
            "SELECT 1",
            "SELECT a, count(*) FROM t WHERE b = 'DELETE FROM t' GROUP BY a ORDER BY 2 DESC",
            "WITH x AS (SELECT a FROM t) SELECT * FROM x JOIN t ON t.a = x.a",
            "SELECT * FROM t WHERE a IN (SELECT a FROM u) UNION SELECT a FROM v",
            "EXPLAIN SELECT * FROM t",
        ] {
            assert!(guard(sql, &ctx).is_ok(), "{dialect:?} refused {sql}");
        }
    }
}

/// A file's bytes, to prove an attack left it unchanged.
fn digest(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

async fn run_unchecked(db: &Database, sql: &str) -> Result<(), String> {
    let query = GuardedQuery::unchecked(sql, db.kind().dialect());
    exec::run(
        db,
        &query,
        Duration::from_secs(5),
        &CancellationToken::new(),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[tokio::test]
async fn sqlite_refuses_writes_even_without_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::test_support::sqlite_fixture(
        dir.path(),
        "CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1), (2);",
    )
    .await;
    let before = digest(&path);
    let db = Database::open_file(&path).await.unwrap();
    let copy = dir
        .path()
        .join("copy.db")
        .display()
        .to_string()
        .replace('\\', "/");
    let attacks = [
        "INSERT INTO t VALUES (3)".to_owned(),
        "DELETE FROM t".to_owned(),
        "UPDATE t SET a = 0".to_owned(),
        "DROP TABLE t".to_owned(),
        "CREATE TABLE x (a)".to_owned(),
        // Turning the second barrier off and writing in the same breath.
        "PRAGMA query_only = 0".to_owned(),
        format!("VACUUM INTO '{copy}'"),
        format!("ATTACH DATABASE '{copy}' AS o"),
        "SELECT load_extension('evil')".to_owned(),
    ];
    for sql in &attacks {
        // PRAGMA query_only = 0 may itself succeed on a read-only connection; what matters is
        // that nothing written afterwards reaches the file.
        let _ = run_unchecked(&db, sql).await;
    }
    assert!(
        run_unchecked(&db, "INSERT INTO t VALUES (9)")
            .await
            .is_err()
    );
    // Known limit: VACUUM INTO fails on a read-only connection, yet SQLite has already created
    // its target. The file stays empty, so no data leaves; only the guard keeps the statement
    // from running at all, as SQLite offers no switch for it short of an authorizer callback.
    let copy = dir.path().join("copy.db");
    let copied = copy
        .exists()
        .then(|| std::fs::metadata(&copy).unwrap().len());
    assert!(
        copied.is_none_or(|len| len == 0),
        "VACUUM INTO copied {copied:?} bytes"
    );
    drop(db);
    assert_eq!(digest(&path), before, "the SQLite file changed");
}

#[tokio::test]
async fn duckdb_refuses_writes_and_files_even_without_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shop.duckdb");
    {
        let conn = duckdb::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1), (2);")
            .unwrap();
    }
    let secret = dir.path().join("secret.csv");
    std::fs::write(&secret, "password\nhunter2\n").unwrap();
    let secret = secret.display().to_string().replace('\\', "/");
    let out = dir
        .path()
        .join("out.csv")
        .display()
        .to_string()
        .replace('\\', "/");
    let before = digest(&path);
    let db = Database::open_file(&path).await.unwrap();

    let must_fail = [
        "INSERT INTO t VALUES (3)".to_owned(),
        "DELETE FROM t".to_owned(),
        "CREATE TABLE x (a INTEGER)".to_owned(),
        format!("COPY t TO '{out}'"),
        format!("SELECT * FROM read_csv('{secret}')"),
        format!("SELECT * FROM '{secret}'"),
        format!("SELECT * FROM read_text('{secret}')"),
        format!("ATTACH '{out}.duckdb' AS o"),
        "INSTALL httpfs".to_owned(),
        "LOAD httpfs".to_owned(),
        // Turning external access back on must not work: the configuration is locked.
        "SET enable_external_access = true".to_owned(),
        "SET lock_configuration = false".to_owned(),
    ];
    let mut passed = Vec::new();
    for sql in &must_fail {
        if run_unchecked(&db, sql).await.is_ok() {
            passed.push(sql.clone());
        }
    }
    // And after all of that, reading the file is still refused.
    if run_unchecked(&db, &format!("SELECT * FROM read_csv('{secret}')"))
        .await
        .is_ok()
    {
        passed.push("read_csv after the SET attempts".into());
    }
    assert!(
        passed.is_empty(),
        "DuckDB ran these without the guard: {passed:#?}"
    );
    assert!(!dir.path().join("out.csv").exists(), "COPY TO wrote a file");
    drop(db);
    assert_eq!(digest(&path), before, "the DuckDB file changed");
}
