//! Saving an export of the schema diagram: PNG, Mermaid or draw.io. The webview builds the bytes
//! from the schema it shows; where they go is chosen by the user in the system dialog.

use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::commands::{CommandError, ErrorCode};

/// Far above any diagram: a PNG of hundreds of tables at twice the size is a few megabytes.
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// The formats a diagram is exported in, by file extension, with the dialog's filter name.
const FORMATS: &[(&str, &str)] = &[
    ("png", "PNG image"),
    ("mmd", "Mermaid diagram"),
    ("drawio", "draw.io diagram"),
];

/// Saves `contents` where the user picks, starting from `file_name`, whose extension must be one
/// of the diagram formats. `Ok(false)` when the user cancels.
#[tauri::command]
#[specta::specta]
pub async fn save_export(
    contents: Vec<u8>,
    file_name: String,
    app: AppHandle,
) -> Result<bool, CommandError> {
    let invalid = |m: &str| CommandError::new(ErrorCode::InvalidInput, m);
    if contents.len() > MAX_BYTES {
        return Err(invalid("the export is too large"));
    }
    // Only a plain name is a suggestion; anything path-like is dropped.
    let name: String = file_name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .take(100)
        .collect();
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
    let Some(&(extension, label)) = FORMATS
        .iter()
        .find(|(e, _)| extension.as_deref() == Some(*e))
    else {
        return Err(invalid("unknown export format"));
    };
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter(label, &[extension])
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
