//! Integration tests against real Postgres and MySQL servers.
//!
//! Run with `just test-int`. Each test starts its own container with testcontainers and loads the
//! `shop` sample; with `DBLIT_TEST_REUSE_DEV_DB=1` they use the databases of `just db-up`
//! instead, which is faster while iterating.

#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use dblit_core::connect::{
    ConnectionProfile, Database, ServerEngine, ServerLimits, TlsMode, TlsSettings,
    execute_unguarded_for_tests,
};
use dblit_core::exec::{self, Cell, ExecError};
use dblit_core::guard::{GuardContext, guard};
use dblit_core::schema::{RelationSource, TableKind, introspect};
use dblit_test_support::{SHOP_SEED, Server, generate, sql_dump};
use secrecy::SecretString;
use sqlx::AssertSqlSafe;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, CopyTargetOptions, GenericImage, ImageExt};
use tokio_util::sync::CancellationToken;

const ADMIN_PASSWORD: &str = "admin-password";
const RO_PASSWORD: &str = "ro-password";
const RW_PASSWORD: &str = "rw-password";

const LIMITS: ServerLimits = ServerLimits {
    statement_timeout: Duration::from_secs(20),
};

/// Where a test server listens and how to log in as the two test users.
struct Target {
    port: u16,
    ro_password: String,
    rw_password: String,
    /// Keeps a test's own container alive until the test ends.
    _container: Option<ContainerAsync<GenericImage>>,
}

fn dev_env() -> Option<HashMap<String, String>> {
    if std::env::var("DBLIT_TEST_REUSE_DEV_DB").as_deref() != Ok("1") {
        return None;
    }
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env")).ok()?;
    Some(
        text.lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .collect(),
    )
}

async fn postgres() -> Target {
    if let Some(env) = dev_env() {
        return Target {
            port: env["DEV_PG_PORT"].parse().unwrap(),
            ro_password: env["DEV_PG_RO_PASSWORD"].clone(),
            rw_password: env["DEV_PG_RW_PASSWORD"].clone(),
            _container: None,
        };
    }
    let container = GenericImage::new("postgres", dblit_test_support::POSTGRES_TAG)
        .with_exposed_port(5432.tcp())
        // Printed only by the final server, after the image's own init step.
        .with_wait_for(WaitFor::message_on_stderr("listening on IPv4 address"))
        .with_env_var("POSTGRES_USER", "dblit_admin")
        .with_env_var("POSTGRES_PASSWORD", ADMIN_PASSWORD)
        .with_env_var("POSTGRES_DB", "shop")
        .start()
        .await
        .expect("start postgres (is Docker running?)");
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    load_postgres(port).await;
    Target {
        port,
        ro_password: RO_PASSWORD.into(),
        rw_password: RW_PASSWORD.into(),
        _container: Some(container),
    }
}

async fn load_postgres(port: u16) {
    let url = format!("postgres://dblit_admin:{ADMIN_PASSWORD}@127.0.0.1:{port}/shop");
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    // Same users as dev/postgres/init/10-users.sh.
    let users = format!(
        "CREATE ROLE dblit_ro LOGIN PASSWORD '{RO_PASSWORD}';
         CREATE ROLE dblit_rw LOGIN PASSWORD '{RW_PASSWORD}';
         GRANT USAGE ON SCHEMA public TO dblit_ro, dblit_rw;
         ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO dblit_ro;
         ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO dblit_rw;"
    );
    sqlx::raw_sql(AssertSqlSafe(users))
        .execute(&pool)
        .await
        .unwrap();
    let dump = sql_dump(&generate(SHOP_SEED), Server::Postgres);
    sqlx::raw_sql(AssertSqlSafe(dump))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

async fn mysql() -> Target {
    if let Some(env) = dev_env() {
        return Target {
            port: env["DEV_MYSQL_PORT"].parse().unwrap(),
            ro_password: env["DEV_MYSQL_RO_PASSWORD"].clone(),
            rw_password: env["DEV_MYSQL_RW_PASSWORD"].clone(),
            _container: None,
        };
    }
    let container = GenericImage::new("mysql", dblit_test_support::MYSQL_TAG)
        .with_exposed_port(3306.tcp())
        // The temporary init server listens on port 0; only the final one prints port 3306.
        .with_wait_for(WaitFor::message_on_stderr("port: 3306"))
        .with_env_var("MYSQL_ROOT_PASSWORD", ADMIN_PASSWORD)
        .with_env_var("MYSQL_DATABASE", "shop")
        .start()
        .await
        .expect("start mysql (is Docker running?)");
    let port = container.get_host_port_ipv4(3306).await.unwrap();
    let url = format!("mysql://root:{ADMIN_PASSWORD}@127.0.0.1:{port}/shop");
    let pool = sqlx::MySqlPool::connect(&url).await.unwrap();
    let users = format!(
        "CREATE USER 'dblit_ro'@'%' IDENTIFIED BY '{RO_PASSWORD}';
         CREATE USER 'dblit_rw'@'%' IDENTIFIED BY '{RW_PASSWORD}';
         GRANT SELECT ON shop.* TO 'dblit_ro'@'%';
         GRANT SELECT, INSERT, UPDATE, DELETE ON shop.* TO 'dblit_rw'@'%';"
    );
    sqlx::raw_sql(AssertSqlSafe(users))
        .execute(&pool)
        .await
        .unwrap();
    let dump = sql_dump(&generate(SHOP_SEED), Server::Mysql);
    sqlx::raw_sql(AssertSqlSafe(dump))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    Target {
        port,
        ro_password: RO_PASSWORD.into(),
        rw_password: RW_PASSWORD.into(),
        _container: Some(container),
    }
}

fn profile(engine: ServerEngine, port: u16, user: &str) -> ConnectionProfile {
    ConnectionProfile {
        id: String::new(),
        name: "test".into(),
        engine,
        host: "127.0.0.1".into(),
        port,
        database: "shop".into(),
        username: user.into(),
        tls: TlsSettings::default(),
        ssh: None,
    }
}

async fn connect(engine: ServerEngine, target: &Target, user: &str) -> Database {
    let password = if user.ends_with("_ro") {
        &target.ro_password
    } else {
        &target.rw_password
    };
    let (db, _) = Database::connect(
        &profile(engine, target.port, user),
        Some(&SecretString::from(password.clone())),
        LIMITS,
    )
    .await
    .unwrap();
    db
}

async fn run(db: &Database, sql: &str, timeout: Duration) -> Result<exec::QueryResult, ExecError> {
    let guarded = guard(
        sql,
        &GuardContext {
            dialect: db.kind().dialect(),
            max_rows: 1000,
        },
    )
    .unwrap();
    exec::run(db, &guarded, timeout, &CancellationToken::new()).await
}

/// Everything that must hold on both servers.
async fn check_server(engine: ServerEngine, target: &Target, endless: &str) {
    let ro = profile(engine, target.port, "dblit_ro");
    let (db, info) = Database::connect(
        &ro,
        Some(&SecretString::from(target.ro_password.clone())),
        LIMITS,
    )
    .await
    .unwrap();
    assert_ne!(info.version, "");
    assert!(!info.write_access.can_write, "{:?}", info.write_access);

    // The read-only user sees the whole schema with its keys.
    let schema = introspect(&db).await.unwrap();
    let tables = schema
        .tables
        .iter()
        .filter(|t| t.kind == TableKind::Table)
        .count();
    let views = schema
        .tables
        .iter()
        .filter(|t| t.kind == TableKind::View)
        .count();
    assert_eq!((tables, views), (8, 1));
    let declared = schema
        .relations
        .iter()
        .filter(|r| r.source == RelationSource::Declared)
        .count();
    assert_eq!(declared, 5, "{:#?}", schema.relations);
    let resi = schema.tables.iter().find(|t| t.name == "resi").unwrap();
    assert_eq!(resi.columns.len(), 5);
    let composite = schema
        .relations
        .iter()
        .find(|r| r.from_columns.len() == 2)
        .expect("resi -> righe_ordine has two columns");
    assert_eq!(composite.from_columns, ["ordine_id", "riga"]);

    // Exact values: integers as numbers, decimals as text.
    let result = run(
        &db,
        "SELECT COUNT(*) AS n, SUM(quantita * prezzo) AS totale FROM righe_ordine WHERE ordine_id <= 10",
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert!(matches!(result.rows[0][0], Cell::Number(n) if n > 0.0));
    assert!(matches!(&result.rows[0][1], Cell::Text(t) if t.contains('.')));

    let limited = run(&db, "SELECT * FROM ordini", Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(limited.rows.len(), 1000);
    assert!(limited.truncated);

    // Cancelling stops the statement on the server and the pool stays usable.
    let guarded = guard(
        endless,
        &GuardContext {
            dialect: db.kind().dialect(),
            max_rows: 10,
        },
    )
    .unwrap();
    let token = CancellationToken::new();
    let trigger = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        trigger.cancel();
    });
    let started = Instant::now();
    let cancelled = exec::run(&db, &guarded, Duration::from_secs(60), &token).await;
    assert!(
        matches!(cancelled, Err(ExecError::Cancelled)),
        "{cancelled:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));

    let timed_out = run(&db, endless, Duration::from_millis(500)).await;
    assert!(
        matches!(timed_out, Err(ExecError::Timeout(_))),
        "{timed_out:?}"
    );
    assert!(run(&db, "SELECT 1", Duration::from_secs(5)).await.is_ok());

    // The session refuses writes even with the guard out of the way.
    let write = execute_unguarded_for_tests(&db, "DELETE FROM resi").await;
    assert!(write.is_err(), "read-only user wrote");

    // A user that may write is reported, and the read-only session still holds for it.
    let rw = connect(engine, target, "dblit_rw").await;
    let (_, rw_info) = Database::connect(
        &profile(engine, target.port, "dblit_rw"),
        Some(&SecretString::from(target.rw_password.clone())),
        LIMITS,
    )
    .await
    .unwrap();
    assert!(rw_info.write_access.can_write);
    assert_ne!(rw_info.write_access.reasons, Vec::<String>::new());
    let write = execute_unguarded_for_tests(&rw, "DELETE FROM resi").await;
    assert!(write.is_err(), "the read-only session let a writer write");
    let still_there = run(&rw, "SELECT COUNT(*) FROM resi", Duration::from_secs(5))
        .await
        .unwrap();
    assert!(matches!(still_there.rows[0][0], Cell::Number(n) if n > 0.0));
}

#[tokio::test]
async fn postgres_read_only_end_to_end() {
    let target = postgres().await;
    check_server(
        ServerEngine::Postgres,
        &target,
        "SELECT COUNT(*) FROM generate_series(1, 2000000000)",
    )
    .await;
}

#[tokio::test]
async fn mysql_read_only_end_to_end() {
    let target = mysql().await;
    check_server(
        ServerEngine::Mysql,
        &target,
        // A bare COUNT(*) of a cross join is answered from metadata; the predicate forces MySQL to look at every combination.
        "SELECT COUNT(*) FROM righe_ordine a, righe_ordine b, righe_ordine c WHERE a.prezzo + b.prezzo + c.prezzo < 0",
    )
    .await;
}

#[tokio::test]
async fn wrong_password_does_not_leak() {
    let target = postgres().await;
    let secret = "not-the-password-1234";
    let error = Database::connect(
        &profile(ServerEngine::Postgres, target.port, "dblit_ro"),
        Some(&SecretString::from(secret)),
        LIMITS,
    )
    .await
    .unwrap_err();
    assert!(!error.to_string().contains(secret), "{error}");
}

/// A Postgres that only accepts TLS, with the development certificates (server named
/// `localhost` only). Started the same way as the `postgres-tls` service in dev/compose.yaml.
async fn postgres_tls(certs: &std::path::Path) -> (ContainerAsync<GenericImage>, u16) {
    let read = |name: &str| std::fs::read(certs.join(name)).unwrap();
    let start = "set -eu
dest=/var/lib/postgresql/certs
mkdir -p $dest
cp /certs-src/server.crt /certs-src/server.key /certs-src/ca.crt $dest/
chown -R postgres:postgres $dest
chmod 600 $dest/server.key
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=$dest/server.crt \
  -c ssl_key_file=$dest/server.key -c ssl_ca_file=$dest/ca.crt -c hba_file=/etc/postgresql/pg_hba.conf";
    let hba = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../dev/postgres/pg_hba_tls.conf"
    ))
    .unwrap();
    let container = GenericImage::new("postgres", dblit_test_support::POSTGRES_TAG)
        .with_exposed_port(5432.tcp())
        .with_wait_for(WaitFor::message_on_stderr("listening on IPv4 address"))
        .with_env_var("POSTGRES_USER", "dblit_admin")
        .with_env_var("POSTGRES_PASSWORD", ADMIN_PASSWORD)
        .with_env_var("POSTGRES_DB", "shop")
        .with_copy_to(
            CopyTargetOptions::new("/certs-src/server.crt"),
            read("server.crt"),
        )
        .with_copy_to(
            CopyTargetOptions::new("/certs-src/server.key"),
            read("server.key"),
        )
        .with_copy_to(CopyTargetOptions::new("/certs-src/ca.crt"), read("ca.crt"))
        .with_copy_to(CopyTargetOptions::new("/etc/postgresql/pg_hba.conf"), hba)
        .with_cmd(["sh", "-c", start])
        .start()
        .await
        .expect("start postgres with TLS (is Docker running?)");
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    (container, port)
}

#[tokio::test]
async fn tls_is_verified_against_the_ca_and_the_host_name() {
    let certs = std::env::temp_dir().join(format!("dblit-int-certs-{}", std::process::id()));
    dblit_test_support::certs::write(&certs).unwrap();
    let (_container, port) = postgres_tls(&certs).await;
    let admin = SecretString::from(ADMIN_PASSWORD);
    let ca = certs.join("ca.crt").display().to_string();
    let connect_with = |host: &str, mode: TlsMode, ca_file: Option<String>| {
        let mut p = profile(ServerEngine::Postgres, port, "dblit_admin");
        p.host = host.into();
        p.tls = TlsSettings {
            mode,
            ca_file,
            ..TlsSettings::default()
        };
        p
    };

    // The certificate names localhost and the dev CA signed it: verified.
    let (_, info) = Database::connect(
        &connect_with("localhost", TlsMode::Verify, Some(ca.clone())),
        Some(&admin),
        LIMITS,
    )
    .await
    .unwrap();
    assert!(info.encrypted && info.verified, "{info:?}");

    // Unknown CA: refused.
    assert!(
        Database::connect(
            &connect_with("localhost", TlsMode::Verify, None),
            Some(&admin),
            LIMITS
        )
        .await
        .is_err()
    );
    // Wrong host name (the certificate does not name 127.0.0.1): refused.
    assert!(
        Database::connect(
            &connect_with("127.0.0.1", TlsMode::Verify, Some(ca.clone())),
            Some(&admin),
            LIMITS
        )
        .await
        .is_err()
    );
    // Encrypted without verification: connects, and says so.
    let (_, info) = Database::connect(
        &connect_with("127.0.0.1", TlsMode::NoVerify, None),
        Some(&admin),
        LIMITS,
    )
    .await
    .unwrap();
    assert!(info.encrypted && !info.verified);
    // No TLS at all: the server only accepts encrypted connections.
    assert!(
        Database::connect(
            &connect_with("127.0.0.1", TlsMode::Disabled, None),
            Some(&admin),
            LIMITS
        )
        .await
        .is_err()
    );
    let _ = std::fs::remove_dir_all(&certs);
}

/// The planner's estimate grows with the query: a self-join of the order lines costs far more
/// than counting the countries, and neither runs.
#[tokio::test]
async fn the_servers_estimate_what_a_query_costs() {
    for (engine, target) in [
        (ServerEngine::Postgres, postgres().await),
        (ServerEngine::Mysql, mysql().await),
    ] {
        let db = connect(engine, &target, "dblit_ro").await;
        let estimate = |sql: &'static str| {
            let db = &db;
            async move {
                let guarded = guard(
                    sql,
                    &GuardContext {
                        dialect: db.kind().dialect(),
                        max_rows: 1000,
                    },
                )
                .unwrap();
                exec::estimated_cost(db, &guarded).await.unwrap()
            }
        };
        let small = estimate("SELECT COUNT(*) FROM paesi")
            .await
            .expect("an estimate");
        let large = estimate(
            "SELECT COUNT(*) FROM righe_ordine a JOIN righe_ordine b ON a.prodotto_id = b.prodotto_id",
        )
        .await
        .expect("an estimate");
        assert!(large > small * 10.0, "{engine:?}: {small} then {large}");
    }
}

/// Public servers often keep `pg_rewrite` from their read-only users, and reading a view's text
/// needs it. The schema still opens, with the views listed and their text left out.
#[tokio::test]
async fn postgres_opens_without_access_to_view_definitions() {
    // It changes a system catalog's grants, so only on a server of its own.
    if dev_env().is_some() {
        return;
    }
    let target = postgres().await;
    let url = format!(
        "postgres://dblit_admin:{ADMIN_PASSWORD}@127.0.0.1:{}/shop",
        target.port
    );
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql("REVOKE SELECT ON pg_catalog.pg_rewrite FROM PUBLIC")
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let db = connect(ServerEngine::Postgres, &target, "dblit_ro").await;
    let schema = introspect(&db).await.unwrap();
    let view = schema
        .tables
        .iter()
        .find(|t| t.name == "ordini_aperti")
        .expect("the view is listed");
    assert_eq!(view.kind, TableKind::View);
    assert!(view.definition.is_none());
    assert!(schema.tables.iter().any(|t| t.name == "ordini"));
    assert_ne!(schema.relations.len(), 0);
}
