//! Connecting to Postgres and MySQL with TLS and a read-only session.

use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{AssertSqlSafe, Executor, Row};

use super::privileges::{self, WriteAccess};
use super::profile::{ConnectionProfile, ServerEngine, TlsMode};
use super::{Engine, MAX_CONNECTIONS, ServerLimits};

/// A server that does not answer within this time is reported as unreachable.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(15);
/// The server-side timeout is a backstop: the client cancels first, with a clearer message, and
/// the server stops the statement on its own if the client is gone.
const SERVER_TIMEOUT_MARGIN: Duration = Duration::from_secs(2);

/// What the app learns about a server when it connects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ServerInfo {
    pub version: String,
    /// Traffic is encrypted.
    pub encrypted: bool,
    /// The certificate and the host name were verified.
    pub verified: bool,
    pub write_access: WriteAccess,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("{0}")]
    Invalid(String),
    /// Already stripped of the password.
    #[error("{0}")]
    Server(String),
}

pub(super) async fn connect(
    profile: &ConnectionProfile,
    password: Option<&SecretString>,
    limits: ServerLimits,
) -> Result<(Engine, ServerInfo), ConnectError> {
    let server_timeout_ms = (limits.statement_timeout + SERVER_TIMEOUT_MARGIN).as_millis();
    let result = match profile.engine {
        ServerEngine::Postgres => connect_postgres(profile, password, server_timeout_ms).await,
        ServerEngine::Mysql => connect_mysql(profile, password, server_timeout_ms).await,
    };
    result.map_err(|error| ConnectError::Server(redact(&error.to_string(), password)))
}

async fn connect_postgres(
    profile: &ConnectionProfile,
    password: Option<&SecretString>,
    server_timeout_ms: u128,
) -> Result<(Engine, ServerInfo), sqlx::Error> {
    let mut options = PgConnectOptions::new()
        .host(profile.host.trim())
        .port(profile.port)
        .database(&profile.database)
        .username(&profile.username)
        .application_name("dblit")
        // Every transaction starts read-only; the executor also opens each query with
        // BEGIN READ ONLY, so a single setting being lost is not enough to write.
        .options([
            ("default_transaction_read_only", "on".to_owned()),
            ("statement_timeout", server_timeout_ms.to_string()),
        ])
        .ssl_mode(pg_ssl_mode(profile));
    if let Some(password) = password {
        options = options.password(password.expose_secret());
    }
    if let Some(ca) = &profile.tls.ca_file {
        options = options.ssl_root_cert(ca);
    }
    if let (Some(cert), Some(key)) = (&profile.tls.client_cert_file, &profile.tls.client_key_file) {
        options = options.ssl_client_cert(cert).ssl_client_key(key);
    }
    let pool = PgPoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .connect_with(options)
        .await?;

    let version: String = sqlx::query_scalar("SHOW server_version")
        .fetch_one(&pool)
        .await?;
    let encrypted: bool = sqlx::query_scalar(
        "SELECT COALESCE((SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()), false)",
    )
    .fetch_one(&pool)
    .await?;
    let write_access = privileges::postgres(&pool).await?;
    let info = ServerInfo {
        version,
        encrypted,
        verified: encrypted && profile.verifies_certificate(),
        write_access,
    };
    Ok((Engine::Postgres(pool), info))
}

async fn connect_mysql(
    profile: &ConnectionProfile,
    password: Option<&SecretString>,
    server_timeout_ms: u128,
) -> Result<(Engine, ServerInfo), sqlx::Error> {
    let mut options = MySqlConnectOptions::new()
        .host(profile.host.trim())
        .port(profile.port)
        .database(&profile.database)
        .username(&profile.username)
        .ssl_mode(mysql_ssl_mode(profile));
    if let Some(password) = password {
        options = options.password(password.expose_secret());
    }
    if let Some(ca) = &profile.tls.ca_file {
        options = options.ssl_ca(ca);
    }
    if let (Some(cert), Some(key)) = (&profile.tls.client_cert_file, &profile.tls.client_key_file) {
        options = options.ssl_client_cert(cert).ssl_client_key(key);
    }
    let pool = MySqlPoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .after_connect(move |conn, _| {
            Box::pin(async move {
                // Applied to every pooled connection, not just the first one.
                conn.execute("SET SESSION TRANSACTION READ ONLY").await?;
                // A number computed here, not user input: safe to format into SQL.
                conn.execute(AssertSqlSafe(format!(
                    "SET SESSION MAX_EXECUTION_TIME = {server_timeout_ms}"
                )))
                .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;

    let version: String = sqlx::query_scalar("SELECT CAST(VERSION() AS CHAR)")
        .fetch_one(&pool)
        .await?;
    let cipher = sqlx::query("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
        .fetch_optional(&pool)
        .await?;
    let encrypted = cipher
        .and_then(|row| row.try_get::<String, _>(1).ok())
        .is_some_and(|c| !c.is_empty());
    let write_access = privileges::mysql(&pool).await?;
    let info = ServerInfo {
        version,
        encrypted,
        verified: encrypted && profile.verifies_certificate(),
        write_access,
    };
    Ok((Engine::Mysql(pool), info))
}

fn pg_ssl_mode(profile: &ConnectionProfile) -> PgSslMode {
    match profile.tls.mode {
        TlsMode::Auto if profile.is_local() => PgSslMode::Prefer,
        TlsMode::Auto | TlsMode::Verify => PgSslMode::VerifyFull,
        TlsMode::NoVerify => PgSslMode::Require,
        TlsMode::Disabled => PgSslMode::Disable,
    }
}

fn mysql_ssl_mode(profile: &ConnectionProfile) -> MySqlSslMode {
    match profile.tls.mode {
        TlsMode::Auto if profile.is_local() => MySqlSslMode::Preferred,
        TlsMode::Auto | TlsMode::Verify => MySqlSslMode::VerifyIdentity,
        TlsMode::NoVerify => MySqlSslMode::Required,
        TlsMode::Disabled => MySqlSslMode::Disabled,
    }
}

/// Driver messages can echo connection details; the password is removed before any message is
/// logged or shown.
fn redact(message: &str, password: Option<&SecretString>) -> String {
    match password.map(ExposeSecret::expose_secret) {
        Some(secret) if !secret.is_empty() => message.replace(secret, "‹redacted›"),
        _ => message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::profile::sample;

    #[test]
    fn tls_modes_map_to_driver_settings() {
        assert!(matches!(
            pg_ssl_mode(&sample("localhost")),
            PgSslMode::Prefer
        ));
        assert!(matches!(
            pg_ssl_mode(&sample("db.example.com")),
            PgSslMode::VerifyFull
        ));
        let mut p = sample("db.example.com");
        p.tls.mode = TlsMode::NoVerify;
        assert!(matches!(pg_ssl_mode(&p), PgSslMode::Require));
        assert!(matches!(mysql_ssl_mode(&p), MySqlSslMode::Required));
        p.tls.mode = TlsMode::Disabled;
        assert!(matches!(mysql_ssl_mode(&p), MySqlSslMode::Disabled));
        p.host = "localhost".into();
        p.tls.mode = TlsMode::Verify;
        assert!(matches!(mysql_ssl_mode(&p), MySqlSslMode::VerifyIdentity));
    }

    #[test]
    fn passwords_never_reach_messages() {
        let secret = SecretString::from("hunter2");
        assert_eq!(
            redact("auth failed for hunter2@db", Some(&secret)),
            "auth failed for ‹redacted›@db"
        );
        assert_eq!(redact("no password", None), "no password");
    }
}
