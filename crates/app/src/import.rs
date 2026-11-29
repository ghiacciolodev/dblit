//! Importing CSV, TSV, Parquet and Excel files into a DuckDB database the app then opens.
//!
//! The webview never names a file: the user picks it in the system dialog, the backend keeps the
//! path, and the preview and the import work on that one. Otherwise a preview could read any
//! file the webview asked for.

use dblit_core::import::{self, ImportError, ImportOptions, ImportPreview};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::AppState;
use crate::commands::{CommandError, ErrorCode, OpenedDatabase, install};
use crate::session;

impl From<ImportError> for CommandError {
    fn from(error: ImportError) -> Self {
        let code = match error {
            ImportError::Write(_) => ErrorCode::Internal,
            _ => ErrorCode::InvalidInput,
        };
        Self::new(code, error.to_string())
    }
}

fn picked(state: &AppState) -> Result<std::path::PathBuf, CommandError> {
    state
        .pending_import
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .ok_or_else(|| CommandError::new(ErrorCode::InvalidInput, "no file picked to import"))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ImportError> + Send + 'static,
) -> Result<T, CommandError> {
    Ok(tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CommandError::new(ErrorCode::Internal, e.to_string()))??)
}

/// Asks the user for a file to import and shows how it would be read. `None` when cancelled.
#[tauri::command]
#[specta::specta]
pub async fn pick_import_file(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<ImportPreview>, CommandError> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter(
            "CSV, TSV, Parquet or Excel",
            &[
                "csv", "tsv", "txt", "parquet", "xlsx", "xlsm", "xlsb", "xls", "ods",
            ],
        )
        .pick_file(move |picked| {
            let _ = sender.send(picked);
        });
    let Some(file) = receiver.await.ok().flatten() else {
        return Ok(None);
    };
    let path = file
        .into_path()
        .map_err(|e| CommandError::new(ErrorCode::InvalidInput, e.to_string()))?;
    let preview = {
        let path = path.clone();
        blocking(move || import::preview(&path, &ImportOptions::default())).await?
    };
    *state
        .pending_import
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
    Ok(Some(preview))
}

/// The picked file read again with the options the user changed.
#[tauri::command]
#[specta::specta]
pub async fn preview_import(
    options: ImportOptions,
    state: State<'_, AppState>,
) -> Result<ImportPreview, CommandError> {
    let path = picked(&state)?;
    blocking(move || import::preview(&path, &options)).await
}

/// Imports the picked file into a new database in the app's data folder and opens it, read-only
/// like any other.
#[tauri::command]
#[specta::specta]
pub async fn import_file(
    options: ImportOptions,
    state: State<'_, AppState>,
) -> Result<OpenedDatabase, CommandError> {
    let path = picked(&state)?;
    let folder = state.paths.data_dir.join("imports");
    let imported = blocking(move || import::import(&path, &options, &folder)).await?;
    tracing::info!(table = %imported.table, rows = imported.rows, "file imported");
    state
        .pending_import
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let session = session::open_file(&state.store, std::path::Path::new(&imported.path)).await?;
    install(&state, session).await
}
