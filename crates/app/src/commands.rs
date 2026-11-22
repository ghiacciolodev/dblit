//! Commands exposed to the webview. Each one is listed in `build.rs` and allowed in
//! `capabilities/main.json`; anything else is rejected by Tauri before it reaches Rust code.

use std::sync::Arc;

use dblit_core::analyze::{self, QueryFootprint};
use dblit_core::config::{Config, ConfigWarning};
use dblit_core::connect::{FileDatabase, FileKind, OpenError};
use dblit_core::paths::AppPaths;
use dblit_core::schema::{self, IntrospectError, Schema};
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::{AppState, Session};

/// Analysis runs on every keystroke; anything this long is a paste accident, not a query.
const MAX_QUERY_LEN: usize = 1_000_000;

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
    /// File name without folders, for the title bar.
    pub name: String,
    pub path: String,
    pub kind: FileKind,
    pub schema: Schema,
}

#[derive(Debug, Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NoDatabase,
    OpenFailed,
    IntrospectionFailed,
    InvalidInput,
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
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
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

impl From<IntrospectError> for CommandError {
    fn from(error: IntrospectError) -> Self {
        Self::new(ErrorCode::IntrospectionFailed, error.to_string())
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
    ConfigSnapshot {
        config: state.config.config.clone(),
        warnings: state.config.warnings.clone(),
    }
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

    tracing::info!(path = %path.display(), "opening database file");
    let db = FileDatabase::open(&path).await?;
    let schema = Arc::new(schema::introspect(&db).await?);
    tracing::info!(tables = schema.tables.len(), "schema loaded");

    let opened = OpenedDatabase {
        name: path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        path: path.display().to_string(),
        kind: db.kind(),
        schema: (*schema).clone(),
    };
    *state.session.write().await = Some(Session { db, schema });
    Ok(Some(opened))
}

#[tauri::command]
#[specta::specta]
pub async fn close_database(state: State<'_, AppState>) -> Result<(), CommandError> {
    *state.session.write().await = None;
    Ok(())
}

/// Finds the schema tables a query uses. Runs on the blocking pool because it is called on every
/// keystroke and must not stall the async runtime.
#[tauri::command]
#[specta::specta]
pub async fn analyze_query(
    sql: String,
    state: State<'_, AppState>,
) -> Result<QueryFootprint, CommandError> {
    if sql.len() > MAX_QUERY_LEN {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "the query is too long to analyse",
        ));
    }
    let schema = state
        .session
        .read()
        .await
        .as_ref()
        .map(|session| Arc::clone(&session.schema))
        .ok_or_else(|| CommandError::new(ErrorCode::NoDatabase, "no database is open"))?;

    tokio::task::spawn_blocking(move || analyze::analyze(&sql, &schema))
        .await
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))
}
