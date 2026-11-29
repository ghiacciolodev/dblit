//! Updates from the project's GitHub releases. The plugin downloads `latest.json` and the new
//! installer, and installs it only if its signature matches the public key in
//! `tauri.conf.json`; the private key never leaves the developer's machine.
//!
//! Driven from Rust commands, like everything else: the page has no updater permission.

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_updater::UpdaterExt;

use crate::AppState;
use crate::commands::{CommandError, ErrorCode};

/// A newer version than the one running.
#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    /// The release notes, as written on the release.
    pub notes: Option<String>,
}

fn failed(error: impl std::fmt::Display) -> CommandError {
    CommandError::new(ErrorCode::Internal, format!("update: {error}"))
}

/// Whether a newer version is out. `None` when this is the newest, when updates are turned off
/// (`general.check_updates = false`) and in development builds, which have nothing to update.
#[tauri::command]
#[specta::specta]
pub async fn check_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<UpdateInfo>, CommandError> {
    if cfg!(debug_assertions) || !state.config.config.general.check_updates {
        return Ok(None);
    }
    let update = app
        .updater()
        .map_err(failed)?
        .check()
        .await
        .map_err(failed)?;
    Ok(update.map(|u| UpdateInfo {
        version: u.version,
        current_version: u.current_version,
        notes: u.body,
    }))
}

/// Downloads the newer version, checks its signature, installs it and restarts. `on_progress`
/// gets the percentage downloaded, when the server says the size.
#[tauri::command]
#[specta::specta]
pub async fn install_update(
    on_progress: Channel<u32>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), CommandError> {
    if cfg!(debug_assertions) || !state.config.config.general.check_updates {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "updates are turned off",
        ));
    }
    let Some(update) = app
        .updater()
        .map_err(failed)?
        .check()
        .await
        .map_err(failed)?
    else {
        return Ok(());
    };
    tracing::info!(version = %update.version, "installing update");
    let mut received: u64 = 0;
    update
        .download_and_install(
            |chunk, total| {
                received += chunk as u64;
                if let Some(total) = total.filter(|t| *t > 0) {
                    let percent =
                        u32::try_from(received.saturating_mul(100) / total).unwrap_or(100);
                    let _ = on_progress.send(percent.min(100));
                }
            },
            || {},
        )
        .await
        .map_err(failed)?;
    app.restart();
}
