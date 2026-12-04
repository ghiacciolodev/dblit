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
    /// Encryption was required and the server offers none. Connecting anyway is the user's
    /// call, never dblit's: the error says which setting would do it, and at what cost.
    #[error(
        "the server does not offer encryption; to connect anyway, set Encryption to No \
         encryption: queries, results and the password then travel in clear text"
    )]
    TlsUnavailable,
    /// The certificate was checked and failed; the reason is one of [`certificate_problem`]'s.
    #[error(
        "the server's certificate could not be verified: {0}; if you trust this server, set \
         Encryption to Encrypt without verifying"
    )]
    CertificateUntrusted(&'static str),
}

/// The certificate failures rustls reports, in words. Anything else stays a plain error.
fn certificate_problem(message: &str) -> Option<&'static str> {
    let reason = message.split("invalid peer certificate:").nth(1)?.trim();
    Some(if reason.starts_with("UnknownIssuer") {
        "it is not signed by an authority this computer knows"
    } else if reason.starts_with("NotValidForName") {
        "it was issued for another host name"
    } else if reason.starts_with("Expired") {
        "it has expired"
    } else if reason.starts_with("NotValidYet") {
        "it is not valid yet"
    } else if reason.starts_with("Revoked") {
        "it has been revoked"
    } else {
        "it is not valid"
    })
}

/// Turns a driver error into what the user can act on, without the password in it.
fn classify(error: &sqlx::Error, password: Option<&SecretString>) -> ConnectError {
    let message = redact(&error.to_string(), password);
    if message.contains("does not support TLS") {
        ConnectError::TlsUnavailable
    } else if let Some(reason) = certificate_problem(&message) {
        ConnectError::CertificateUntrusted(reason)
    } else {
        ConnectError::Server(message)
    }
}

/// MySQL's answer to a variable it does not have (error 1193), as older servers and MariaDB
/// give for `MAX_EXECUTION_TIME`.
fn lacks_execution_time(error: &sqlx::Error) -> bool {
    error.to_string().contains("Unknown system variable")
}

/// `PgBouncer` and the poolers built on it (Neon, Supabase and others) refuse the `options`
/// startup parameter, which carries the read-only default and the timeout.
fn refuses_startup_options(error: &sqlx::Error) -> bool {
    error.to_string().contains("unsupported startup parameter")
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
    result.map_err(|error| classify(&error, password))
}

async fn connect_postgres(
    profile: &ConnectionProfile,
    password: Option<&SecretString>,
    server_timeout_ms: u128,
) -> Result<(Engine, ServerInfo), sqlx::Error> {
    match connect_postgres_with(profile, password, Some(server_timeout_ms)).await {
        // Through a pooler the session settings could not hold anyway: the pooler hands each
        // transaction to whichever server connection is free. Every query still runs in its own
        // BEGIN READ ONLY transaction with SET LOCAL statement_timeout (see exec), and the guard
        // checks it first.
        Err(error) if refuses_startup_options(&error) => {
            connect_postgres_with(profile, password, None).await
        }
        other => other,
    }
}

async fn connect_postgres_with(
    profile: &ConnectionProfile,
    password: Option<&SecretString>,
    session_settings: Option<u128>,
) -> Result<(Engine, ServerInfo), sqlx::Error> {
    let mut options = PgConnectOptions::new()
        .host(profile.host.trim())
        .port(profile.port)
        .database(&profile.database)
        .username(&profile.username)
        .application_name("dblit")
        .ssl_mode(pg_ssl_mode(profile));
    if let Some(server_timeout_ms) = session_settings {
        // Every transaction starts read-only; the executor also opens each query with
        // BEGIN READ ONLY, so a single setting being lost is not enough to write.
        options = options.options([
            ("default_transaction_read_only", "on".to_owned()),
            ("statement_timeout", server_timeout_ms.to_string()),
        ]);
    }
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
                let timeout = conn
                    .execute(AssertSqlSafe(format!(
                        "SET SESSION MAX_EXECUTION_TIME = {server_timeout_ms}"
                    )))
                    .await;
                match timeout {
                    // MySQL before 5.7.8 and MariaDB have no such variable. The server-side
                    // timeout is only a backstop: the client still stops the query on time.
                    Err(error) if lacks_execution_time(&error) => Ok(()),
                    other => other.map(|_| ()),
                }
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

    #[test]
    fn encryption_failures_say_what_to_change() {
        let none = sqlx::Error::Tls(
            "error occurred while attempting to establish a TLS connection: server does not \
             support TLS"
                .into(),
        );
        assert!(matches!(
            classify(&none, None),
            ConnectError::TlsUnavailable
        ));
        let unknown = sqlx::Error::Protocol(
            "error communicating with database: invalid peer certificate: UnknownIssuer".into(),
        );
        assert!(matches!(
            classify(&unknown, None),
            ConnectError::CertificateUntrusted(reason) if reason.contains("authority")
        ));
        let name = sqlx::Error::Protocol("invalid peer certificate: NotValidForName".into());
        assert!(matches!(
            classify(&name, None),
            ConnectError::CertificateUntrusted(reason) if reason.contains("host name")
        ));
        let other = sqlx::Error::Protocol("password authentication failed for user x".into());
        assert!(matches!(classify(&other, None), ConnectError::Server(_)));
    }

    #[test]
    fn poolers_that_refuse_startup_options_are_recognised() {
        let neon = sqlx::Error::Protocol(
            "unsupported startup parameter in options: default_transaction_read_only".into(),
        );
        assert!(refuses_startup_options(&neon));
        assert!(!refuses_startup_options(&sqlx::Error::PoolTimedOut));
    }

    #[test]
    fn older_mysql_without_execution_time_is_accepted() {
        let old = sqlx::Error::Protocol(
            "1193 (HY000): Unknown system variable 'MAX_EXECUTION_TIME'".into(),
        );
        assert!(lacks_execution_time(&old));
        assert!(!lacks_execution_time(&sqlx::Error::PoolTimedOut));
    }
}
