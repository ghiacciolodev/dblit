//! Commands exposed to the webview. Each one is listed in `build.rs` and allowed in
//! `capabilities/main.json`; anything else is rejected by Tauri before it reaches Rust code.

use dblit_core::config::{Config, ConfigWarning};
use dblit_core::paths::AppPaths;
use serde::Serialize;
use tauri::State;

use crate::AppState;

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
