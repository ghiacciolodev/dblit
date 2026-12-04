//! Commands exposed to the webview. Each one is listed in `build.rs` and allowed in
//! `capabilities/main.json`; anything else is rejected by Tauri before it reaches Rust code.
//!
//! Every argument comes from the webview and is validated here: lengths, existing ids, finite
//! numbers, paths the user chose before.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dblit_core::analyze::{self, QueryFootprint};
use dblit_core::config::{Config, ConfigWarning};
use dblit_core::connect::ssh::{self, KnownHosts, SshError};
use dblit_core::connect::{
    ConnectError, ConnectionProfile, Database, DbKind, OpenError, ServerInfo, ServerLimits,
};
use dblit_core::exec::{self, ExecError, QueryResult};
use dblit_core::guard::{GuardContext, GuardError, guard};
use dblit_core::paths::AppPaths;
use dblit_core::schema::{IntrospectError, RelationSource, Schema};
use dblit_core::secrets::{SecretError, connection_key, ssh_key};
use dblit_core::store::{Decision, HistoryEntry, Outcome, RecentSource, TablePosition};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;

use crate::session::{self, ConnectionWarning, Session};
use crate::{AppState, RunSlot};

/// Analysis runs on every keystroke; anything this long is a paste accident, not a query.
const MAX_QUERY_LEN: usize = 1_000_000;
const MAX_PATH_LEN: usize = 4096;
/// Diagram coordinates beyond this are a bug or a hostile caller, not a layout.
const MAX_COORDINATE: f64 = 10_000_000.0;
const RECENT_LIMIT: u32 = 12;
const HISTORY_LIMIT: u32 = 100;

#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct AppInfo {
    pub version: String,
    pub paths: AppPaths,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct ConfigSnapshot {
    pub config: Config,
    pub warnings: Vec<ConfigWarning>,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct OpenedDatabase {
    /// File name or connection name, for the title bar.
    pub name: String,
    /// The full path of a file (also the key for the recent list) or `connection:<id>`.
    pub source: String,
    pub kind: DbKind,
    pub schema: Schema,
    /// Tables the user moved by hand; the rest come from the automatic layout.
    pub positions: Vec<TablePosition>,
    /// Servers only: version, encryption and write access found at connect time.
    pub server: Option<ServerInfo>,
    /// Shown for as long as the connection is open.
    pub warnings: Vec<ConnectionWarning>,
}

/// A password typed in the interface. It crosses the IPC boundary once, when a connection is
/// saved or tested, and goes straight into a `SecretString`: never kept as a plain `String`.
#[derive(Deserialize, specta::Type)]
#[serde(transparent)]
pub struct PasswordInput(#[specta(type = String)] SecretString);

#[derive(Debug, Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NoDatabase,
    OpenFailed,
    ConnectFailed,
    Keychain,
    IntrospectionFailed,
    InvalidInput,
    NotAllowed,
    QueryRefused,
    QueryFailed,
    /// The planner expects the query to cost more than `limits.explain_cost_threshold`: run it
    /// again with `confirm_cost` once the user agrees.
    CostAboveThreshold,
    /// The server offers no encryption and the profile requires it.
    TlsUnavailable,
    /// The server's certificate failed verification.
    CertificateUntrusted,
    /// The SSH bastion's key is not recorded yet: the message carries its fingerprint, and
    /// `trust_host_key` records it once the user confirms.
    HostKeyUnknown,
    /// Ollama is not running or the model is not installed.
    ModelUnavailable,
    /// The model answered with an error or something unusable.
    ModelFailed,
    Cancelled,
    Timeout,
    Internal,
}

/// What the webview receives when a command fails. The code is stable for the UI to branch on;
/// the message is for people.
#[derive(Debug, Clone, Serialize, specta::Type, thiserror::Error)]
#[error("{message}")]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<OpenError> for CommandError {
    fn from(error: OpenError) -> Self {
        Self::new(ErrorCode::OpenFailed, error.to_string())
    }
}

impl From<ConnectError> for CommandError {
    fn from(error: ConnectError) -> Self {
        let message = error.to_string();
        match error {
            ConnectError::Invalid(message) => Self::new(ErrorCode::InvalidInput, message),
            ConnectError::Server(message) => Self::new(ErrorCode::ConnectFailed, message),
            ConnectError::TlsUnavailable => Self::new(ErrorCode::TlsUnavailable, message),
            ConnectError::CertificateUntrusted(_) => {
                Self::new(ErrorCode::CertificateUntrusted, message)
            }
        }
    }
}

impl From<SecretError> for CommandError {
    fn from(error: SecretError) -> Self {
        Self::new(ErrorCode::Keychain, error.to_string())
    }
}

impl From<IntrospectError> for CommandError {
    fn from(error: IntrospectError) -> Self {
        Self::new(ErrorCode::IntrospectionFailed, error.to_string())
    }
}

impl From<GuardError> for CommandError {
    fn from(error: GuardError) -> Self {
        Self::new(ErrorCode::QueryRefused, error.to_string())
    }
}

impl From<ExecError> for CommandError {
    fn from(error: ExecError) -> Self {
        let code = match error {
            ExecError::Cancelled => ErrorCode::Cancelled,
            ExecError::Timeout(_) => ErrorCode::Timeout,
            _ => ErrorCode::QueryFailed,
        };
        Self::new(code, error.to_string())
    }
}

impl From<dblit_core::store::StoreError> for CommandError {
    fn from(error: dblit_core::store::StoreError) -> Self {
        Self::new(ErrorCode::Internal, error.to_string())
    }
}

pub(crate) async fn current(state: &AppState) -> Result<Arc<Session>, CommandError> {
    state
        .session
        .read()
        .await
        .clone()
        .ok_or_else(|| CommandError::new(ErrorCode::NoDatabase, "no database is open"))
}

fn check_query(sql: &str) -> Result<(), CommandError> {
    if sql.len() > MAX_QUERY_LEN {
        Err(CommandError::new(
            ErrorCode::InvalidInput,
            "the query is too long",
        ))
    } else {
        Ok(())
    }
}

pub(crate) async fn install(
    state: &AppState,
    session: Session,
) -> Result<OpenedDatabase, CommandError> {
    let opened = session.describe(&state.store).await?;
    state.cancel_running();
    *state.session.write().await = Some(Arc::new(session));
    Ok(opened)
}

fn limits(state: &AppState) -> ServerLimits {
    ServerLimits {
        statement_timeout: Duration::from_millis(u64::from(
            state.config.config.limits.statement_timeout_ms.get(),
        )),
    }
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands state over by value.
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        paths: state.paths.clone(),
    }
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands state over by value.
pub fn get_config(state: State<'_, AppState>) -> ConfigSnapshot {
    let mut config = state.config.config.clone();
    // The model can be switched while the app runs; the rest is read once at startup.
    config.llm = state.active_model().0;
    ConfigSnapshot {
        config,
        warnings: state.config.warnings.clone(),
    }
}

/// Saves the theme in `config.toml`; the page applies it at once.
#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands state over by value.
pub fn set_theme(
    theme: dblit_core::config::Theme,
    state: State<'_, AppState>,
) -> Result<(), CommandError> {
    dblit_core::config::save_theme(&state.paths.config_file, theme)
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))
}

/// Saves the interface language in `config.toml` and returns the one to show now (`en` or
/// `it`); the page then loads the interface built for it.
#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands state over by value.
pub fn set_language(
    language: dblit_core::config::Language,
    state: State<'_, AppState>,
) -> Result<String, CommandError> {
    dblit_core::config::save_language(&state.paths.config_file, language)
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))?;
    Ok(language
        .resolve(sys_locale::get_locale().as_deref())
        .to_owned())
}

/// The database already open, for example from the command line or before a reload.
#[tauri::command]
#[specta::specta]
pub async fn current_database(
    state: State<'_, AppState>,
) -> Result<Option<OpenedDatabase>, CommandError> {
    let Some(session) = state.session.read().await.clone() else {
        return Ok(None);
    };
    Ok(Some(session.describe(&state.store).await?))
}

/// Shows the native file picker and opens the chosen file read-only. Returns `None` when the
/// user cancels. The picker runs here, not in the webview, so the interface never gets file
/// system access: it only learns the path that was chosen.
#[tauri::command]
#[specta::specta]
pub async fn open_database(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<OpenedDatabase>, CommandError> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter(
            "SQLite or DuckDB",
            &["sqlite", "sqlite3", "db", "duckdb", "ddb"],
        )
        .add_filter("All files", &["*"])
        .pick_file(move |picked| {
            // The receiver is gone only if the command was dropped; nothing to report then.
            let _ = sender.send(picked);
        });

    let Some(picked) = receiver.await.ok().flatten() else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|e| CommandError::new(ErrorCode::OpenFailed, e.to_string()))?;
    let session = session::open_file(&state.store, &path).await?;
    Ok(Some(install(&state, session).await?))
}

/// Reopens a file from the recent list. Only paths the user once picked are accepted, so the
/// webview cannot open arbitrary files by naming them.
#[tauri::command]
#[specta::specta]
pub async fn open_recent(
    source: String,
    state: State<'_, AppState>,
) -> Result<OpenedDatabase, CommandError> {
    if source.len() > MAX_PATH_LEN || !state.store.is_recent(&source).await? {
        return Err(CommandError::new(
            ErrorCode::NotAllowed,
            "this file is not in the recent list",
        ));
    }
    let session = session::open_file(&state.store, &PathBuf::from(source)).await?;
    install(&state, session).await
}

/// Saved server connections, without passwords.
#[tauri::command]
#[specta::specta]
pub async fn list_connections(
    state: State<'_, AppState>,
) -> Result<Vec<ConnectionProfile>, CommandError> {
    Ok(state.store.connections().await?)
}

/// Creates or updates a connection. `password`: `None` keeps the stored one, an empty string
/// removes it (for servers that authenticate otherwise), anything else replaces it.
#[tauri::command]
#[specta::specta]
pub async fn save_connection(
    mut profile: ConnectionProfile,
    password: Option<PasswordInput>,
    ssh_secret: Option<PasswordInput>,
    state: State<'_, AppState>,
) -> Result<ConnectionProfile, CommandError> {
    profile
        .validate()
        .map_err(|message| CommandError::new(ErrorCode::InvalidInput, message))?;
    if profile.id.is_empty() {
        profile.id = new_id()?;
    } else if state.store.connection(&profile.id).await?.is_none() {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "unknown connection",
        ));
    }
    for (input, key) in [
        (password, connection_key(&profile.id)),
        (ssh_secret, ssh_key(&profile.id)),
    ] {
        if let Some(PasswordInput(secret)) = input {
            let secrets = Arc::clone(&state.secrets);
            tokio::task::spawn_blocking(move || {
                if secret.expose_secret().is_empty() {
                    secrets.delete(&key)
                } else {
                    secrets.set(&key, &secret)
                }
            })
            .await
            .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))??;
        }
    }
    state.store.save_connection(&profile).await?;
    Ok(profile)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_connection(id: String, state: State<'_, AppState>) -> Result<(), CommandError> {
    if state.store.connection(&id).await?.is_none() {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "unknown connection",
        ));
    }
    for key in [connection_key(&id), ssh_key(&id)] {
        let secrets = Arc::clone(&state.secrets);
        tokio::task::spawn_blocking(move || secrets.delete(&key))
            .await
            .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))??;
    }
    Ok(state.store.delete_connection(&id).await?)
}

/// Connects with the given settings, reports what it found and disconnects. With no password
/// given, a saved connection uses the one in the keychain.
#[tauri::command]
#[specta::specta]
pub async fn test_connection(
    profile: ConnectionProfile,
    password: Option<PasswordInput>,
    ssh_secret: Option<PasswordInput>,
    state: State<'_, AppState>,
) -> Result<ServerInfo, CommandError> {
    let password = match password {
        Some(PasswordInput(password)) => Some(password),
        None if !profile.id.is_empty() => stored_password(&state, &profile.id).await?,
        None => None,
    };
    let ssh_secret = match ssh_secret {
        Some(PasswordInput(secret)) => Some(secret),
        None if !profile.id.is_empty() => stored_secret(&state, ssh_key(&profile.id)).await?,
        None => None,
    };
    let (db, info) = reach(&state, &profile, password.as_ref(), ssh_secret.as_ref()).await?;
    drop(db);
    Ok(info)
}

/// Connects directly, or through the profile's SSH bastion. An unknown bastion key is kept so
/// `trust_host_key` can record it once the user has seen its fingerprint.
pub(crate) async fn reach(
    state: &AppState,
    profile: &ConnectionProfile,
    password: Option<&SecretString>,
    ssh_secret: Option<&SecretString>,
) -> Result<(Database, ServerInfo), CommandError> {
    let Some(settings) = &profile.ssh else {
        return Ok(Database::connect(profile, password, limits(state)).await?);
    };
    let known = KnownHosts::in_folder(&state.paths.data_dir);
    let tunnel = ssh::open(
        settings,
        ssh_secret,
        &known,
        profile.host.trim(),
        profile.port,
    )
    .await
    .map_err(|error| {
        let message = error.to_string();
        match error {
            SshError::UnknownHost { pending, .. } => {
                *state
                    .pending_host_key
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(*pending);
                CommandError::new(ErrorCode::HostKeyUnknown, message)
            }
            SshError::Setup(_) => CommandError::new(ErrorCode::InvalidInput, message),
            _ => CommandError::new(ErrorCode::ConnectFailed, message),
        }
    })?;
    tracing::info!(bastion = %settings.host, "SSH tunnel open");
    Ok(Database::connect_tunnelled(profile, password, limits(state), tunnel).await?)
}

/// The bastion key waiting for confirmation, with its host and fingerprint, for the dialog.
#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct PendingHostKey {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
}

/// Records the bastion key the last connection found unknown, after the user compared its
/// fingerprint. `fingerprint` must be the one shown, so a different key can never be trusted
/// by mistake.
#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands arguments and state over by value.
pub fn trust_host_key(
    fingerprint: String,
    state: State<'_, AppState>,
) -> Result<PendingHostKey, CommandError> {
    let pending = state
        .pending_host_key
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .filter(|p| p.fingerprint == fingerprint)
        .ok_or_else(|| CommandError::new(ErrorCode::InvalidInput, "no such host key to trust"))?;
    KnownHosts::in_folder(&state.paths.data_dir)
        .trust(&pending.host, pending.port, &pending.key)
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))?;
    tracing::info!(host = %pending.host, fingerprint = %pending.fingerprint, "SSH host key trusted");
    Ok(PendingHostKey {
        host: pending.host,
        port: pending.port,
        fingerprint: pending.fingerprint,
    })
}

/// Connects to a saved server and makes it the open database.
#[tauri::command]
#[specta::specta]
pub async fn open_connection(
    id: String,
    state: State<'_, AppState>,
) -> Result<OpenedDatabase, CommandError> {
    let profile = state
        .store
        .connection(&id)
        .await?
        .ok_or_else(|| CommandError::new(ErrorCode::InvalidInput, "unknown connection"))?;
    let password = stored_password(&state, &id).await?;
    let ssh_secret = stored_secret(&state, ssh_key(&id)).await?;
    let (db, info) = reach(&state, &profile, password.as_ref(), ssh_secret.as_ref()).await?;
    let session = session::from_server(&state.store, &profile, db, info).await?;
    install(&state, session).await
}

/// Native picker for a certificate or key file. The webview only receives the chosen path.
#[tauri::command]
#[specta::specta]
pub async fn pick_certificate(app: AppHandle) -> Result<Option<String>, CommandError> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("Certificates and keys (PEM)", &["pem", "crt", "cer", "key"])
        .add_filter("All files", &["*"])
        .pick_file(move |picked| {
            let _ = sender.send(picked);
        });
    let Some(picked) = receiver.await.ok().flatten() else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|e| CommandError::new(ErrorCode::InvalidInput, e.to_string()))?;
    Ok(Some(path.display().to_string()))
}

/// A CSV export larger than this is not a query result the table could show.
const MAX_EXPORT_BYTES: usize = 64 * 1024 * 1024;

/// Saves an exported result where the user picks in the system dialog. The webview builds the
/// text from the rows it shows; it never chooses the path. `Ok(false)` when the user cancels.
#[tauri::command]
#[specta::specta]
pub async fn save_csv(
    contents: String,
    file_name: String,
    app: AppHandle,
) -> Result<bool, CommandError> {
    if contents.len() > MAX_EXPORT_BYTES {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "the export is too large",
        ));
    }
    // Only the name is a suggestion; anything path-like in it is dropped.
    let name: String = file_name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .take(100)
        .collect();
    let name = if name.trim().is_empty() {
        "result.csv".to_owned()
    } else {
        name
    };
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("CSV", &["csv"])
        .set_file_name(name)
        .save_file(move |picked| {
            let _ = sender.send(picked);
        });
    let Some(picked) = receiver.await.ok().flatten() else {
        return Ok(false);
    };
    let path = picked
        .into_path()
        .map_err(|e| CommandError::new(ErrorCode::InvalidInput, e.to_string()))?;
    tokio::task::spawn_blocking(move || std::fs::write(&path, contents))
        .await
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))?
        .map_err(|e| {
            CommandError::new(ErrorCode::Internal, format!("cannot write the file: {e}"))
        })?;
    Ok(true)
}

async fn stored_password(state: &AppState, id: &str) -> Result<Option<SecretString>, CommandError> {
    stored_secret(state, connection_key(id)).await
}

async fn stored_secret(
    state: &AppState,
    key: String,
) -> Result<Option<SecretString>, CommandError> {
    let secrets = Arc::clone(&state.secrets);
    Ok(tokio::task::spawn_blocking(move || secrets.get(&key))
        .await
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))??)
}

/// 128 random bits as hex: unique without coordination, and meaningless outside dblit.
fn new_id() -> Result<String, CommandError> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| {
        CommandError::new(ErrorCode::Internal, format!("no system randomness: {e}"))
    })?;
    let mut id = String::with_capacity(32);
    for b in bytes {
        let _ = write!(id, "{b:02x}");
    }
    Ok(id)
}

#[tauri::command]
#[specta::specta]
pub async fn recent_sources(state: State<'_, AppState>) -> Result<Vec<RecentSource>, CommandError> {
    Ok(state.store.recent(RECENT_LIMIT).await?)
}

#[tauri::command]
#[specta::specta]
pub async fn close_database(state: State<'_, AppState>) -> Result<(), CommandError> {
    state.cancel_running();
    *state.session.write().await = None;
    Ok(())
}

/// Finds the tables, columns and joins a query uses. Runs on the blocking pool because it is
/// called on every keystroke and must not stall the async runtime.
#[tauri::command]
#[specta::specta]
pub async fn analyze_query(
    sql: String,
    state: State<'_, AppState>,
) -> Result<QueryFootprint, CommandError> {
    check_query(&sql)?;
    let schema = current(&state).await?.schema()?;
    tokio::task::spawn_blocking(move || analyze::analyze(&sql, &schema))
        .await
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))
}

#[tauri::command]
#[specta::specta]
pub async fn format_query(sql: String, state: State<'_, AppState>) -> Result<String, CommandError> {
    check_query(&sql)?;
    let dialect = current(&state).await?.db.kind().dialect();
    analyze::format(&sql, dialect)
        .map_err(|message| CommandError::new(ErrorCode::QueryRefused, message))
}

/// Runs a query through the guard, read-only, with the configured row and time limits. A new
/// run cancels the one still going.
#[tauri::command]
#[specta::specta]
pub async fn run_query(
    sql: String,
    confirm_cost: bool,
    state: State<'_, AppState>,
) -> Result<QueryResult, CommandError> {
    check_query(&sql)?;
    let session = current(&state).await?;
    let limits = &state.config.config.limits;

    let guarded = match guard(
        &sql,
        &GuardContext {
            dialect: session.db.kind().dialect(),
            max_rows: limits.max_rows.get(),
        },
    ) {
        Ok(guarded) => guarded,
        Err(error) => {
            remember(&state, &session, &sql, &Outcome::Failed(error.to_string())).await;
            return Err(error.into());
        }
    };

    // A query the planner expects to be heavy runs only once the user said so: on a shared
    // server one careless join can slow everyone down.
    if !confirm_cost {
        let threshold = match session.db.kind() {
            dblit_core::connect::DbKind::Postgres => {
                Some(limits.explain_cost_threshold.postgres.get())
            }
            dblit_core::connect::DbKind::Mysql => Some(limits.explain_cost_threshold.mysql.get()),
            _ => None,
        };
        if let Some(threshold) = threshold
            && let Ok(Some(cost)) = exec::estimated_cost(&session.db, &guarded).await
            && cost > threshold
        {
            tracing::info!(cost, threshold, "query held for confirmation");
            return Err(CommandError::new(
                ErrorCode::CostAboveThreshold,
                format!(
                    "the server estimates this query at {cost:.0}, above the threshold of \
                     {threshold:.0} set in limits.explain_cost_threshold"
                ),
            ));
        }
    }

    let (run_id, token) = state.start_run();
    let timeout = Duration::from_millis(u64::from(limits.statement_timeout_ms.get()));
    // The SQL itself is logged only at debug level: it can contain data.
    tracing::debug!(sql = guarded.sql(), "running query");
    let outcome = exec::run(&session.db, &guarded, timeout, &token).await;
    state.finish_run(run_id);

    match outcome {
        Ok(result) => {
            let count = u32::try_from(result.rows.len()).unwrap_or(u32::MAX);
            tracing::info!(
                rows = count,
                elapsed_ms = result.elapsed_ms,
                "query finished"
            );
            remember(
                &state,
                &session,
                &sql,
                &Outcome::Rows {
                    count,
                    elapsed_ms: result.elapsed_ms,
                },
            )
            .await;
            Ok(result)
        }
        Err(error) => {
            tracing::info!(kind = error.kind(), "query failed");
            tracing::debug!(%error, "query failed");
            remember(&state, &session, &sql, &Outcome::Failed(error.to_string())).await;
            Err(error.into())
        }
    }
}

pub(crate) async fn remember(state: &AppState, session: &Session, sql: &str, outcome: &Outcome) {
    if let Err(error) = state.store.add_history(&session.source, sql, outcome).await {
        tracing::warn!(%error, "the query history could not be updated");
    }
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands state over by value.
pub fn cancel_query(state: State<'_, AppState>) {
    state.cancel_running();
}

#[tauri::command]
#[specta::specta]
pub async fn query_history(state: State<'_, AppState>) -> Result<Vec<HistoryEntry>, CommandError> {
    let session = current(&state).await?;
    Ok(state.store.history(&session.source, HISTORY_LIMIT).await?)
}

#[tauri::command]
#[specta::specta]
pub async fn save_table_position(
    position: TablePosition,
    state: State<'_, AppState>,
) -> Result<(), CommandError> {
    let session = current(&state).await?;
    let valid = |v: f64| v.is_finite() && v.abs() < MAX_COORDINATE;
    if !valid(position.x)
        || !valid(position.y)
        || session.schema()?.table(&position.table_id).is_none()
    {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "invalid table position",
        ));
    }
    Ok(state
        .store
        .save_position(&session.source, &position)
        .await?)
}

#[tauri::command]
#[specta::specta]
pub async fn reset_layout(state: State<'_, AppState>) -> Result<(), CommandError> {
    let session = current(&state).await?;
    Ok(state.store.clear_positions(&session.source).await?)
}

/// Confirms or rejects an inferred relation and returns the updated schema.
#[tauri::command]
#[specta::specta]
pub async fn decide_relation(
    key: String,
    decision: Decision,
    state: State<'_, AppState>,
) -> Result<Schema, CommandError> {
    let session = current(&state).await?;
    let schema = session.schema()?;
    let known = schema.relations.iter().any(|r| {
        matches!(
            r.source,
            RelationSource::Inferred | RelationSource::Confirmed
        ) && r.key() == key
    });
    if !known {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "no inferred relation with this key",
        ));
    }
    state
        .store
        .decide_relation(&session.source, &key, decision)
        .await?;
    let updated = session::load_schema(&state.store, &session.db, &session.source).await?;
    session.set_schema(updated.clone())?;
    Ok(updated)
}

/// One cancellable task at a time: starting a new one cancels the previous, and finishing only
/// clears the slot if it still holds the same task.
fn start_in(slot: &RunSlot, id: u64) -> CancellationToken {
    let token = CancellationToken::new();
    let mut running = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, previous)) = running.take() {
        previous.cancel();
    }
    *running = Some((id, token.clone()));
    token
}

fn finish_in(slot: &RunSlot, id: u64) {
    let mut running = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if running.as_ref().is_some_and(|(current, _)| *current == id) {
        *running = None;
    }
}

fn cancel_in(slot: &RunSlot) {
    let mut running = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, token)) = running.take() {
        token.cancel();
    }
}

impl AppState {
    fn start_run(&self) -> (u64, CancellationToken) {
        let id = self.next_run_id();
        (id, start_in(&self.running, id))
    }

    fn finish_run(&self, id: u64) {
        finish_in(&self.running, id);
    }

    /// Stops the running query and the assistant: both belong to the database being closed.
    pub(crate) fn cancel_running(&self) {
        cancel_in(&self.running);
        cancel_in(&self.assistant);
    }

    pub(crate) fn start_assistant(&self) -> (u64, CancellationToken) {
        let id = self.next_run_id();
        (id, start_in(&self.assistant, id))
    }

    pub(crate) fn finish_assistant(&self, id: u64) {
        finish_in(&self.assistant, id);
    }

    pub(crate) fn cancel_assistant(&self) {
        cancel_in(&self.assistant);
    }

    fn next_run_id(&self) -> u64 {
        self.run_ids
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1
    }
}
